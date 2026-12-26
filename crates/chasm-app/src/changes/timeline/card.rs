//! The card over a commit's files: its message, when and in which turn it
//! was made; over a range or a turn, what that is. And what comes after a
//! commit, under its last file.

use chasm_model::Harness;
use gpui::{Div, Stateful};

use super::*;
use crate::icons::{Icon, icon};
use crate::style::Pressable;

/// A message longer than this, in characters, shows its first paragraph
/// until opened.
const LONG: usize = 260;
/// The lines of it that show then.
const CUT_LINES: usize = 4;

/// A turn, as its chat and the timeline tell it.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::changes) struct TurnMade {
    pub(super) session: SessionId,
    pub(super) prompt: ActionId,
    pub(in crate::changes) title: String,
    pub(super) agent: Option<Harness>,
    pub(super) at_ms: i64,
}

/// What the card says.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::changes) enum Card {
    Commit {
        commit: HistoryCommit,
        /// What it says of where the commit is.
        facts: Vec<String>,
        turn: Option<TurnMade>,
    },
    /// The commits from `first` on.
    Range {
        count: usize,
        first: String,
        /// The last, or none when it goes on to what is uncommitted.
        last: Option<String>,
    },
    Turn(TurnMade),
}

/// A message with the lines of each paragraph joined, for a panel of any
/// width. Lines that start as an item of a list, or indented, stay.
fn flow(body: &str) -> String {
    let own = |line: &str| {
        let numbered = line.trim_start_matches(|c: char| c.is_ascii_digit());
        line.is_empty()
            || line.starts_with([' ', '\t', '>', '|', '#'])
            || ["- ", "* ", "+ ", "```"]
                .iter()
                .any(|m| line.starts_with(m))
            || (numbered.len() < line.len() && [". ", ") "].iter().any(|m| numbered.starts_with(m)))
            || trailer(line)
    };
    let mut out = String::new();
    let mut code = false;
    let mut before_blank = true;
    for line in body.lines().map(str::trim_end) {
        let fence = line.starts_with("```");
        // An item goes on with the indented lines under it.
        let goes_on = !code && !before_blank && (!own(line) || continues(line));
        if !out.is_empty() {
            out.push(if goes_on { ' ' } else { '\n' });
        }
        out.push_str(if goes_on { line.trim_start() } else { line });
        code ^= fence;
        before_blank = line.is_empty() || fence;
    }
    out
}

/// A line indented as the rest of a list's item is, not as code is.
fn continues(line: &str) -> bool {
    let indent = line.len() - line.trim_start_matches(' ').len();
    let text = &line[indent..];
    (1..4).contains(&indent) && !["- ", "* ", "+ "].iter().any(|m| text.starts_with(m))
}

/// A line such as `Reviewed-by: someone`.
fn trailer(line: &str) -> bool {
    line.split_once(": ").is_some_and(|(key, _)| {
        key.contains('-') && key.chars().all(|c| c.is_ascii_alphabetic() || c == '-')
    })
}

impl ChangesView {
    /// The turn the prompt of `session` started, as far as it is known.
    pub(in crate::changes) fn turn_made(
        &self,
        session: SessionId,
        prompt: ActionId,
    ) -> Option<TurnMade> {
        let history = self.timeline.history.as_deref();
        let recipient = self.recipient.as_ref().filter(|r| r.id == session);
        let made = history
            .and_then(|h| (h.turns.iter()).find(|t| t.session == session && t.prompt == prompt));
        if let Some(turn) = made {
            return Some(TurnMade {
                session,
                prompt,
                title: turn.title.clone(),
                agent: Some(turn.agent),
                at_ms: turn.at_ms,
            });
        }
        let agent = recipient?.harness;
        let turn = |title: &str, at_ms| TurnMade {
            session,
            prompt,
            title: title.to_owned(),
            agent,
            at_ms,
        };
        (history.and_then(|h| h.last_turn.as_ref()))
            .filter(|t| t.prompt == prompt)
            .map(|t| turn(&t.title, t.at_ms))
            .or_else(|| {
                let t = self.turns.iter().find(|t| t.prompt == prompt)?;
                Some(turn(&t.title, t.at_ms))
            })
    }

    /// What the card over the diff says; none over the whole branch, what
    /// is uncommitted, or a range the history doesn't list.
    pub(in crate::changes) fn about_card(&self) -> Option<Card> {
        if let ChangeScope::Turn { session, prompt } = self.scope {
            return self.turn_made(session, prompt).map(Card::Turn);
        }
        if let Some(commit) = self.unlisted(&self.scope) {
            let read = self.timeline.history.is_some();
            return Some(Card::Commit {
                commit: commit.clone(),
                facts: Vec::from_iter(read.then(|| "Not in the commit list".to_owned())),
                turn: None,
            });
        }
        let shown = self.drawn()?;
        let row = match (self.scope.clone(), shown.chosen()) {
            (ChangeScope::Stopped {}, Chosen::Span(..)) => Row::Commit(0),
            (ChangeScope::Commits { .. }, Chosen::Span(new, old)) if new == old => {
                Row::Commit(new - 1)
            }
            (ChangeScope::Commits { .. } | ChangeScope::Since { .. }, Chosen::Span(new, old)) => {
                let oid = |place: usize| shown.own().get(place - 1).map(|c| c.oid.clone());
                return Some(Card::Range {
                    count: old + 1 - new.max(1),
                    first: oid(old)?,
                    last: (new > 0).then(|| oid(new)).flatten(),
                });
            }
            (_, Chosen::Other(row)) => row,
            _ => return None,
        };
        let commit = shown.commit_of(row)?.clone();
        let mut facts = Vec::new();
        let turn = commit
            .turn
            .and_then(|t| shown.history.turns.get(t as usize));
        match row {
            Row::New(_) | Row::Earlier(_) => {
                let base = shown.history.base.as_ref()?;
                facts.push(format!("On {}", base.name));
            }
            _ => {
                if turn.is_none() && shown.has_turns() {
                    facts.push("Outside any turn".to_owned());
                }
                if shown.history.remote.is_some() && matches!(row, Row::Commit(_)) {
                    let pushed = if commit.pushed {
                        "Pushed"
                    } else {
                        "Not pushed"
                    };
                    facts.push(pushed.to_owned());
                }
            }
        }
        Some(Card::Commit {
            facts,
            turn: turn.and_then(|t| self.turn_made(t.session, t.prompt)),
            commit,
        })
    }

    /// What the scope picked is called.
    pub(super) fn scope_title(&self) -> String {
        let hash = |oid: &str| format!("Commit {}", short_oid(oid));
        let shown = self.shown();
        let commits = |new: usize, old: usize| match new {
            0 => format!("{} and uncommitted", plural(old, "commit", "commits")),
            _ => plural(old + 1 - new, "commit", "commits"),
        };
        match self.scope_picked() {
            ChangeScope::Branch {} => self.everything_named(false),
            ChangeScope::Uncommitted {} => "Uncommitted".to_owned(),
            ChangeScope::Stopped {} => (shown.as_ref())
                .and_then(|s| s.rebase()?.commit.as_ref())
                .map_or("The stopped rebase".to_owned(), |c| c.subject.clone()),
            ChangeScope::Turn { session, prompt } => {
                if shown.is_some_and(|s| s.chosen() == Chosen::Last) {
                    return "Last turn".to_owned();
                }
                (self.turn_made(*session, *prompt))
                    .map_or("One turn".to_owned(), |t| format!("“{}”", t.title))
            }
            ChangeScope::Commits { first, last } if first == last => {
                let listed = self.timeline.history().and_then(|h| find(h, last));
                (listed.map(|(_, c)| c))
                    .or_else(|| self.unlisted(self.scope_picked()))
                    .map_or_else(|| hash(last), |c| c.subject.clone())
            }
            ChangeScope::Commits { last, .. } => match shown.map(|s| s.chosen()) {
                Some(Chosen::Span(new, old)) => commits(new, old),
                _ => format!("Commits to {}", short_oid(last)),
            },
            ChangeScope::Since { first } => match shown.map(|s| s.chosen()) {
                Some(Chosen::Span(_, old)) => commits(0, old),
                _ => format!("Since {}", short_oid(first)),
            },
            ChangeScope::From { .. } => "Since departure".to_owned(),
        }
    }

    /// Where in the branch the diff's bar says it is.
    pub(in crate::changes) fn scope_place(&self) -> String {
        let shown = self.shown();
        if let Some(shown) = &shown
            && shown.rebase().is_none()
            && let Some(at) = shown.single()
        {
            let of = rows::own_total(shown.history);
            return format!("Commit {} of {of}", shown.number(at));
        }
        let stopped = (shown.as_ref())
            .filter(|s| s.chosen() == Chosen::Other(Row::Stopped))
            .and_then(|s| s.rebase());
        if let Some(rebase) = stopped {
            let at = rebase.done + 1;
            return format!("Commit {at} of {}", at + rebase.left);
        }
        match shown.as_ref().map(|s| (s.chosen(), &s.history.base)) {
            Some((Chosen::Other(Row::New(_) | Row::Earlier(_)), Some(base))) => {
                format!("On {}", base.name)
            }
            _ => self.scope_title(),
        }
    }

    /// Brings the card up to date: there is one or not, and as tall as it
    /// now is.
    pub(in crate::changes) fn recard(&mut self) {
        let card = self.about_card();
        if card != self.carded {
            self.relist();
            if self.items.first() == Some(&Item::About) {
                self.list.remeasure_items(0..1);
            }
        }
    }

    /// The card at the top of the diff.
    pub(in crate::changes) fn about(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(card) = &self.carded else {
            return div().into_any_element();
        };
        let wide = self.wide();
        let now = crate::sidebar::now_ms();
        let heading = |text: String| {
            div()
                .id("changes-about-title")
                .w_full()
                .whitespace_normal()
                .map(|d| match wide {
                    true => d.ty(style::ty::TITLE),
                    false => d.ty(style::ty::UI),
                })
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(style::strong())
                .on_mouse_down(MouseButton::Left, cx.listener(Self::refer_press))
                .child(SharedString::from(text))
        };
        let facts = || {
            div()
                .mt(style::space::S8)
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x(style::space::S10)
                .gap_y(style::space::S2)
                .ty(style::ty::CAPTION)
                .text_color(style::muted())
        };
        let about = div()
            .w_full()
            .map(|d| match wide {
                true => d.px(style::space::S20).py(style::space::S16),
                false => (d.px(style::space::S14))
                    .pt(style::space::S12)
                    .pb(style::r(13.)),
            })
            .border_b_1()
            .border_color(style::border());
        match card {
            Card::Commit {
                commit,
                facts: said,
                turn,
            } => about
                .child(heading(match commit.subject.is_empty() {
                    true => "No message".to_owned(),
                    false => commit.subject.clone(),
                }))
                .children(self.message_body(commit, cx))
                .child(
                    facts()
                        .child(self.hash_button(&commit.oid, cx))
                        .child(long_ago(commit.authored_ms, now))
                        .children(said.iter().cloned()),
                )
                .children(turn.as_ref().map(|turn| self.turn_row(turn, cx)))
                .into_any_element(),
            Card::Range { count, first, last } => {
                let rest = if last.is_none() {
                    " and what is uncommitted"
                } else {
                    ""
                };
                let to = last.as_deref().map_or("now", short_oid);
                about
                    .child(heading(format!(
                        "{}{rest}",
                        plural(*count, "commit", "commits")
                    )))
                    .child(
                        facts().child(
                            div()
                                .ty_beside(style::ty::CAPTION.mono(), style::ty::CAPTION, cx)
                                .child(format!("{} – {to}", short_oid(first))),
                        ),
                    )
                    .into_any_element()
            }
            Card::Turn(turn) => {
                let title = match turn.title.is_empty() {
                    true => "Agent's turn".to_owned(),
                    false => format!("“{}”", turn.title),
                };
                let number = self.turn_number(turn, cx);
                let who = self
                    .agents
                    .get(&turn.session)
                    .cloned()
                    .or_else(|| Some(turn.agent?.display_name().to_owned()));
                let who = match (who, number) {
                    (Some(who), Some(n)) => Some(format!("{who}, turn {n}")),
                    (None, Some(n)) => Some(format!("Turn {n}")),
                    (who, None) => who,
                };
                let (session, prompt, titled) = (turn.session, turn.prompt, turn.title.clone());
                about
                    .child(heading(title))
                    .child(
                        facts()
                            .children(who.map(|who| {
                                div()
                                    .max_w_full()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(who)
                            }))
                            .child(long_ago(turn.at_ms, now))
                            .child(link("changes-turn-chat", "Show in chat").on_click(
                                cx.listener(move |_, _, _, cx| {
                                    cx.emit(ChangesEvent::ShowTurn {
                                        session,
                                        prompt,
                                        title: titled.clone(),
                                    })
                                }),
                            )),
                    )
                    .into_any_element()
            }
        }
    }

    /// The number of `turn` in its chat, counting from 1, if that has it.
    pub(super) fn turn_number(&self, turn: &TurnMade, cx: &App) -> Option<u32> {
        let chat = self.chat.as_ref()?.upgrade()?;
        let chat = chat.read(cx);
        (chat.session() == turn.session)
            .then(|| chat.number_of(turn.prompt, &turn.title, cx))
            .flatten()
    }

    /// The commit's message under its subject.
    fn message_body(&self, commit: &HistoryCommit, cx: &mut Context<Self>) -> Option<Div> {
        let mut body = flow(commit.body.trim());
        if body.is_empty() {
            return None;
        }
        let long = body.chars().count() > LONG;
        let cut = long && !self.timeline.body_open;
        if cut {
            body.truncate(body.find("\n\n").unwrap_or(body.len()));
        } else if commit.body_cut {
            body.push('…');
        }
        let text = div()
            .w_full()
            // About 72 characters.
            .max_w(style::r(500.))
            .mt(style::space::S6)
            .whitespace_normal()
            .ty(style::ty::UI)
            .text_color(style::text2())
            .when(cut, |d| d.line_clamp(CUT_LINES))
            .child(SharedString::from(body));
        Some(div().w_full().child(text).when(cut, |d| {
            d.child(
                div().flex().child(
                    link("changes-commit-more", "Show all").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.timeline.show_body();
                            this.list.remeasure_items(0..1);
                            cx.notify();
                        },
                    )),
                ),
            )
        }))
    }

    /// The commit's short hash, copied whole by a click.
    fn hash_button(&self, oid: &str, cx: &mut Context<Self>) -> Stateful<Div> {
        let oid = oid.to_owned();
        div()
            .id("changes-commit-hash")
            .relative()
            .ty_beside(style::ty::CAPTION.mono(), style::ty::CAPTION, cx)
            .cursor_pointer()
            .hover(|d| d.text_color(style::text()))
            .tooltip_beside(|_, cx| crate::tooltip::keyed("Copy the commit's hash", Some("Y"), cx))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::refer_press))
            .child(short_oid(&oid).to_owned())
            .children(crate::dev_control::maybe_target(|| "changes-commit-hash"))
            .on_click(cx.listener(move |_, event: &gpui::ClickEvent, _, cx| {
                if !event.modifiers().secondary(cx) {
                    cx.emit(ChangesEvent::Copy(oid.clone()))
                }
            }))
    }

    /// The turn a commit was made in, which a click shows.
    fn turn_row(&self, turn: &TurnMade, cx: &mut Context<Self>) -> Div {
        let scope = ChangeScope::Turn {
            session: turn.session,
            prompt: turn.prompt,
        };
        let title = match turn.title.is_empty() {
            true => "Agent's turn".to_owned(),
            false => turn.title.clone(),
        };
        div().flex().child(
            div()
                .id("changes-commit-turn")
                .relative()
                .max_w_full()
                .mt(style::space::S4)
                .ml(-style::space::S6)
                .px(style::space::S6)
                .py(style::space::S2)
                .flex()
                .items_center()
                .gap(style::space::S7)
                .rounded(style::radius::R6)
                .ty(style::ty::CAPTION)
                .text_color(style::text2())
                .whitespace_nowrap()
                .cursor_pointer()
                .tinted_to(style::text())
                .tooltip_beside(|_, cx| crate::tooltip::text("Show what this turn did", cx))
                .children(
                    turn.agent.map(|agent| {
                        crate::harness::mark(agent, style::icon::I14, style::muted(), 1.)
                    }),
                )
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(title),
                )
                .child(icon(Icon::ChevronRight, style::icon::I10).text_color(style::muted()))
                .children(crate::dev_control::maybe_target(|| "changes-commit-turn"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_scope(scope.clone(), cx);
                    this.timeline.reveal = true;
                })),
        )
    }

    /// The commit after the one shown, or what is uncommitted after the
    /// last: what `›` goes to. Only from one commit, read as a whole.
    pub(in crate::changes) fn next_named(&self) -> Option<String> {
        let shown = self.drawn()?;
        let at = shown.single().filter(|_| shown.rebase().is_none())?;
        match at.checked_sub(1) {
            Some(newer) => Some(shown.own()[newer].subject.clone()),
            None => shown.dirty().then(|| "Uncommitted".to_owned()),
        }
    }

    /// The step to the next commit, under the last file.
    pub(in crate::changes) fn next_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(name) = self.next_named() else {
            return div().into_any_element();
        };
        div()
            .id("changes-next")
            .relative()
            .w_full()
            .h(style::r(40.))
            .px(style::space::S14)
            .flex()
            .items_center()
            .gap(style::space::S8)
            .border_t_1()
            .border_color(style::border())
            .ty(style::ty::UI)
            .text_color(style::muted())
            .whitespace_nowrap()
            .cursor_pointer()
            .tinted_to(style::text())
            .tooltip_beside(|_, cx| crate::tooltip::keyed("Next commit", Some("]"), cx))
            .child("Next")
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_color(style::text())
                    .child(name),
            )
            .child(icon(Icon::ChevronRight, style::icon::I12).text_color(style::muted()))
            .children(crate::dev_control::maybe_target(|| "changes-next"))
            .on_click(cx.listener(|this, _, _, cx| this.step_commit(false, false, cx)))
            .into_any_element()
    }
}

/// Words that do something, in the colour of a link.
fn link(id: &'static str, text: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .relative()
        .ty(style::ty::CAPTION)
        .text_color(style::accent())
        .cursor_pointer()
        .hover(|d| d.underline())
        .child(text)
        .children(crate::dev_control::maybe_target(|| id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_flows_but_keeps_its_lists_and_trailers() {
        assert_eq!(
            flow("One two\nthree.\n\nFour\nfive."),
            "One two three.\n\nFour five."
        );
        assert_eq!(
            flow("It does:\n- one\n  thing\n- another\n\n    code\n    more\n1. first\n"),
            "It does:\n- one thing\n- another\n\n    code\n    more\n1. first"
        );
        assert_eq!(
            flow("Text\nReviewed-by: A\nSigned-off-by: B"),
            "Text\nReviewed-by: A\nSigned-off-by: B"
        );
        assert_eq!(flow("a\n```\nx\ny\n```\nb"), "a\n```\nx\ny\n```\nb");
    }
}
