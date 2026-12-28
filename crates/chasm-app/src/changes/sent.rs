//! What is told of comments once they are sent. The user's own are in the
//! message then, which their chat has. chasmd tells what became of the review
//! threads in it.

use chasm_client::View;
use chasm_protocol::{Rejection, ThreadState, Topic};
use gpui::{Div, Stateful, Subscription};

use super::threads::{was_sent, went_to};
use super::*;
use crate::actions::prompts::{Gate, waits_for_user};
use crate::sidebar::now_ms;
use crate::sync::Lease;

/// What is said of comments that went, furthest from their agent first.
const WAYS: [&str; 4] = ["not sent", "queued", "in a draft", "sent"];

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// The `Live` of a session that has threads queued.
pub(super) struct Following {
    lease: Lease,
    _told: Subscription,
    /// Whether its queue stands still until the user acts on it, unless a run
    /// is starting, and even if one is.
    stopped: [bool; 2],
}

/// A chat comments went to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatName {
    pub title: String,
    pub archived: bool,
    /// A run of it is starting.
    pub starting: bool,
}

/// What became of comments, naming their chat: `sent to`, its title, `3m
/// ago`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Tag {
    pub before: String,
    pub chat: Option<TagChat>,
    pub after: String,
    /// What a row says for all of it, where that is too long for one.
    pub short: Option<String>,
    /// The title stands in quotation marks.
    pub quoted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TagChat {
    pub name: ChatName,
    pub session: SessionId,
    /// The prompt to go to, once it went.
    pub prompt: Option<ActionId>,
}

impl Tag {
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            before: text.into(),
            chat: None,
            after: String::new(),
            short: None,
            quoted: false,
        }
    }

    /// The chat's title as it is told, and how it ends if it is cut.
    fn title(&self) -> Option<(String, &'static str)> {
        let title = &self.chat.as_ref()?.name.title;
        Some(match self.quoted {
            true => (format!("“{title}”"), "…”"),
            false => (title.clone(), "…"),
        })
    }

    /// All of it, for a tooltip or a reader that has the room.
    pub fn whole(&self) -> String {
        let mut out = self.before.clone();
        if let Some((title, _)) = self.title() {
            out.push_str(&format!(" {title}"));
        }
        if !self.after.is_empty() {
            out.push_str(&format!(" {}", self.after));
        }
        if self.chat.as_ref().is_some_and(|chat| chat.name.archived) {
            out.push_str(" (archived)");
        }
        out
    }
}

/// Why chasmd didn't take comments.
pub(super) fn refused(reason: &Rejection) -> String {
    match reason {
        Rejection::AlreadyResolved {} => "Not sent: some were sent already".to_owned(),
        reason => format!("Not sent: {}", crate::review_failure::refusal(reason)),
    }
}

/// How long ago comments went.
pub(super) fn when(at_ms: i64) -> String {
    let now = now_ms();
    match now - at_ms {
        ms if (DAY_MS..2 * DAY_MS).contains(&ms) => "yesterday".into(),
        _ => match crate::sidebar::ago(at_ms, now) {
            ago if ago == "now" => "just now".into(),
            ago => format!("{ago} ago"),
        },
    }
}

impl ChangesView {
    /// Holds the `Live` of each session that has threads shown queued.
    pub(super) fn follow_queues(&mut self, cx: &mut Context<Self>) {
        let queued = |state: &ThreadState| match state {
            ThreadState::Queued { session, .. } => Some(*session),
            _ => None,
        };
        let sessions: HashSet<_> = (self.threads().iter())
            .filter_map(|t| queued(&t.told.state))
            .collect();
        self.queues.retain(|session, _| sessions.contains(session));
        for session in sessions {
            if self.queues.contains_key(&session) {
                continue;
            }
            let topic = Topic::Live { session };
            let lease = self.hub.update(cx, |hub, cx| hub.acquire(topic, cx));
            let told = cx.observe(lease.cell(), move |this: &mut Self, _, cx| {
                this.queue_told(session, cx)
            });
            let following = Following {
                lease,
                _told: told,
                stopped: [false; 2],
            };
            self.queues.insert(session, following);
            // One that is open already may not change any more.
            self.queue_told(session, cx);
        }
    }

    fn queue_told(&mut self, session: SessionId, cx: &mut Context<Self>) {
        let Some(following) = self.queues.get_mut(&session) else {
            return;
        };
        let Some((View::Live(live), true)) = self.hub.read(cx).view(&following.lease) else {
            return;
        };
        let stopped = [false, true].map(|starting| {
            let gate = Gate {
                starting,
                ..Gate::default()
            };
            live.as_deref()
                .is_some_and(|live| waits_for_user(live, gate))
        });
        if std::mem::replace(&mut following.stopped, stopped) != stopped {
            cx.notify();
        }
    }

    /// The user sends, chooses others or another chat: what wasn't done
    /// before is told no more.
    pub(super) fn go_on(&mut self) {
        self.outcome = None;
        let failed: Vec<_> = self.unreached().map(|(_, prompt)| prompt).collect();
        self.gone_on.extend(failed);
    }

    /// What became of the last thing done with the comments here, and
    /// whether it was done, until the user goes on or has none left.
    pub(super) fn told(&self, cx: &App) -> Option<(String, bool)> {
        let (worktree, outcome) = self.outcome.as_ref()?;
        let some = self.drafting.is_some()
            || !self.pending().is_empty()
            || (self.threads().iter()).any(|t| t.told.checked || !was_sent(&t.told));
        let says = match outcome {
            _ if self.worktree.as_ref() != Some(worktree) => return None,
            Outcome::Sent(says) => return Some((says.clone(), true)),
            Outcome::Refused(why) => why.clone(),
            Outcome::NotNow => match self.no_send(cx) {
                Some(why) => format!("Not sent: {why}"),
                None => "Not sent".to_owned(),
            },
        };
        some.then_some((says, false))
    }

    /// The chat and the prompt of each thread that didn't reach its agent.
    fn unreached(&self) -> impl Iterator<Item = (SessionId, ActionId)> {
        self.checked_threads().filter_map(|t| match t.told.state {
            ThreadState::Failed { session, prompt } => Some((session, prompt)),
            _ => None,
        })
    }

    /// The chat that a thread failed to reach last.
    pub(super) fn failed_at(&self) -> Option<SessionId> {
        (self.unreached().max_by_key(|(_, prompt)| *prompt)).map(|(session, _)| session)
    }

    /// That threads didn't reach their chat, until the user goes on.
    pub(super) fn failed_tag(&self) -> Option<Tag> {
        let failed: Vec<_> = self.unreached().collect();
        let (first, _) = *(failed.iter()).find(|(_, prompt)| !self.gone_on.contains(prompt))?;
        if failed.iter().any(|(session, _)| *session != first) {
            return Some(Tag::plain("Not sent"));
        }
        let says = match self.going_out() > failed.len() {
            true => format!("{} not sent", failed.len()),
            false => "Not sent".to_owned(),
        };
        let mut tag = self.tag_of((format!("{says} to"), says), first, None, String::new());
        tag.quoted = true;
        Some(tag)
    }

    /// Once nothing is left to send, how many threads went, of those furthest
    /// from their agent; and how many went where.
    pub(super) fn settled(&self) -> Option<(String, String)> {
        if self.going_out() > 0 {
            return None;
        }
        let mut went: Vec<(&'static str, String, usize)> = Vec::new();
        for thread in self.threads() {
            let state = &thread.told.state;
            let Some((word, tag)) = self.went_as(state).zip(self.state_tag(state)) else {
                continue;
            };
            let whole = tag.whole();
            match went.iter_mut().find(|(_, other, _)| *other == whole) {
                Some((.., so_far)) => *so_far += 1,
                None => went.push((word, whole, 1)),
            }
        }
        went.sort_by_key(|(word, ..)| WAYS.iter().position(|way| way == word));
        let &(word, ..) = went.first()?;
        let its = went.iter().filter(|(other, ..)| *other == word);
        let n: usize = its.map(|(.., n)| n).sum();
        let says = match n == self.threads().len() {
            true => format!("All {word}"),
            false => format!("{n} {word}"),
        };
        let lines: Vec<_> = (went.iter())
            .map(|(_, whole, n)| format!("{n} {whole}"))
            .collect();
        Some((says, lines.join("\n")))
    }

    /// Whether what is queued for `session` isn't sent before the user acts on
    /// it, as its chat says.
    fn stopped(&self, session: SessionId) -> bool {
        let name = self.chat_names.get(&session).and_then(Option::as_ref);
        let starting = name.is_some_and(|name| name.starting);
        let following = self.queues.get(&session);
        following.is_some_and(|f| f.stopped[usize::from(starting)])
    }

    /// What became of a thread in `state` in a word, if it was sent.
    pub(super) fn went_as(&self, state: &ThreadState) -> Option<&'static str> {
        match state {
            ThreadState::Open {} => None,
            ThreadState::Failed { .. } => Some("not sent"),
            ThreadState::Queued { session, .. } if self.stopped(*session) => Some("not sent"),
            ThreadState::Queued { .. } => Some("queued"),
            ThreadState::Drafted { .. } => Some("in a draft"),
            ThreadState::Sent { .. } => Some("sent"),
        }
    }

    /// A tag that names the chat `session`: `before` it, or the second
    /// where it isn't known yet.
    pub(super) fn tag_of(
        &self,
        (before, nameless): (String, String),
        session: SessionId,
        prompt: Option<ActionId>,
        after: String,
    ) -> Tag {
        match self.chat_names.get(&session) {
            Some(Some(name)) => Tag {
                before,
                chat: Some(TagChat {
                    name: name.clone(),
                    session,
                    prompt,
                }),
                after,
                short: None,
                quoted: false,
            },
            Some(None) => Tag {
                before: format!("{before} a deleted chat"),
                chat: None,
                after,
                short: None,
                quoted: false,
            },
            None => Tag {
                before: nameless,
                chat: None,
                after,
                short: None,
                quoted: false,
            },
        }
    }

    /// What became of a thread in `state`, if it was sent.
    pub(super) fn state_tag(&self, state: &ThreadState) -> Option<Tag> {
        match state {
            ThreadState::Open {} => None,
            ThreadState::Queued { session, .. } => {
                let before = match self.stopped(*session) {
                    true => ("not sent, waiting in".to_owned(), "not sent".to_owned()),
                    false => ("queued for".to_owned(), "queued".to_owned()),
                };
                Some(self.tag_of(before, *session, None, String::new()))
            }
            ThreadState::Sent {
                session,
                prompt,
                at_ms,
            } => {
                let before = ("sent to".to_owned(), "sent".to_owned());
                Some(self.tag_of(before, *session, Some(*prompt), when(*at_ms)))
            }
            ThreadState::Failed { session, .. } => {
                let before = ("not sent to".to_owned(), "not sent".to_owned());
                Some(self.tag_of(before, *session, None, String::new()))
            }
            ThreadState::Drafted { session } => {
                let before = "moved to the draft of".to_owned();
                let before = (before, "moved to a draft".to_owned());
                Some(self.tag_of(before, *session, None, String::new()))
            }
        }
    }

    /// The sessions threads shown went to, whose names the tags need.
    pub fn sent_to(&self) -> HashSet<SessionId> {
        let threads = self.threads().iter();
        threads.filter_map(|t| went_to(&t.told.state)).collect()
    }

    /// What those are called; `None` for one that is no more.
    pub fn set_chat_names(
        &mut self,
        names: HashMap<SessionId, Option<ChatName>>,
        cx: &mut Context<Self>,
    ) {
        if self.chat_names != names {
            self.chat_names = names;
            cx.notify();
        }
    }

    /// `tag` in a row of `base` text. The chat's title gives way first; the
    /// tooltip has all of it, and a click goes to the chat.
    pub(super) fn tag_line(
        &self,
        id: impl Into<SharedString>,
        tag: Tag,
        base: style::ty::Type,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let id = id.into();
        let piece = |text: String| {
            div()
                .flex_none()
                .child(text)
                .beside(style::ty::CAPTION, base)
        };
        let short = |text: String| {
            div()
                .min_w_0()
                .truncate()
                .child(text)
                .beside(style::ty::CAPTION, base)
        };
        let whole = SharedString::from(tag.whole());
        let title = tag.title();
        let chat = tag.chat.clone();
        let cut = chat.is_some() || tag.short.is_some();
        div()
            .id(gpui::ElementId::Name(id.clone()))
            .relative()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .items_center()
            .gap(style::r(3.))
            .whitespace_nowrap()
            .text_color(style::muted())
            .debug_selector(|| id.to_string())
            .children(crate::dev_control::maybe_target(|| id.clone()))
            .map(|d| match tag.short {
                Some(text) => d.child(short(text)),
                None => d
                    .child(piece(tag.before))
                    .children(title.map(|(title, cut)| {
                        div()
                            .min_w_0()
                            .truncate()
                            .text_overflow(gpui::TextOverflow::Truncate(cut.into()))
                            .child(title)
                            .beside(style::ty::CAPTION, base)
                    }))
                    .children((!tag.after.is_empty()).then(|| piece(tag.after))),
            })
            .when(cut, |d| {
                d.tooltip_beside(move |_, cx| crate::tooltip::text(whole.clone(), cx))
            })
            .when_some(chat, |d, chat| {
                d.cursor_pointer()
                    .hover(|d| d.text_color(style::text()))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.stop_propagation();
                        cx.emit(match chat.prompt {
                            Some(prompt) => ChangesEvent::ShowTurn {
                                session: chat.session,
                                prompt,
                                title: String::new(),
                            },
                            None => ChangesEvent::ShowChat(chat.session),
                        });
                    }))
            })
    }
}
