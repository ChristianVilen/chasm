//! A reference to changes in git in a prompt: how its chip shows, a
//! commit's subject and short hash, and how one gets into the composer.

use chasm_model::{ChangesReference, GitReference};
use chasm_ui::inline_text::Segment;
use gpui::{Context, Focusable as _, Window};

use super::file_mention::{self, Look};
use super::{ChatView, Mode, mentions};
use crate::icons::Icon;

/// Longest name a chip shows whole; a longer one loses its end.
const NAME_MAX: usize = 40;

/// Asks the shell to put references in the selected chat's message, each
/// as a chip at the cursor.
#[derive(Clone, Debug, PartialEq, Eq, gpui::Action)]
#[action(namespace = chat, no_json)]
pub struct ReferInChat(pub Vec<GitReference>);

/// Asks the shell to show what a sent prompt's reference names.
#[derive(Clone, Debug, PartialEq, Eq, gpui::Action)]
#[action(namespace = chat, no_json)]
pub struct ShowGitReference(pub GitReference);

/// What referring to something did to the message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Referred {
    Added,
    /// The cursor is beside the same references: nothing changed.
    AlreadyThere,
}

/// Why there is no composer to put a reference in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoComposer {
    /// No chat is selected: a terminal is, or nothing.
    NoChat,
    Archived,
    /// The session's directory is gone, so it takes no prompts.
    CheckoutMissing,
    /// The rewind dock is in the composer's place.
    Rewinding,
    /// Something over the chat has the keys.
    Covered,
}

impl NoComposer {
    /// What to tell the user.
    pub fn why(self) -> &'static str {
        match self {
            Self::NoChat => "Select a chat to refer to this in.",
            Self::Archived => "The session is archived.",
            Self::CheckoutMissing => "The session\u{2019}s directory is gone.",
            Self::Rewinding => "Finish or cancel the rewind first.",
            Self::Covered => "The chat can\u{2019}t be written in now.",
        }
    }
}

pub fn look(reference: &GitReference) -> Look {
    let name = reference.name();
    let (icon, parent, detail) = match reference {
        GitReference::Commit(c) => (Icon::Dot, Some(c.short().to_owned()), Some(c.hash.clone())),
        GitReference::Commits(c) => {
            let end = if c.uncommitted {
                "now"
            } else {
                c.newest.short()
            };
            let line = |c: &chasm_model::CommitReference| format!("{} {}", c.short(), c.subject);
            let detail = if c.oldest.hash == c.newest.hash {
                line(&c.newest)
            } else {
                format!("{}\n{}", line(&c.newest), line(&c.oldest))
            };
            let parent = format!("{}\u{2013}{end}", c.oldest.short());
            (Icon::Dot, Some(parent), Some(detail))
        }
        GitReference::Changes(ChangesReference::Uncommitted {}) => (Icon::Circle, None, None),
        GitReference::Changes(ChangesReference::SinceBase { .. }) => (Icon::Branch, None, None),
        GitReference::Turn(t) => (Icon::Agent, t.turn.map(|n| format!("turn {n}")), None),
    };
    Look {
        icon,
        name: chasm_model::shorten(&name, NAME_MAX),
        parent,
        tip: match detail {
            Some(detail) => format!("{name}\n{detail}"),
            None => name,
        },
        missing: false,
    }
}

pub fn segments(reference: &GitReference, zoom: f32) -> Vec<Segment> {
    let show = ShowGitReference(reference.clone());
    file_mention::segments(
        &look(reference),
        zoom,
        Box::new(move |window, cx| window.dispatch_action(Box::new(show.clone()), cx)),
        None,
    )
}

impl ChatView {
    /// Why the chat has no composer to write in now, if it has none.
    pub(super) fn no_composer(&self) -> Option<NoComposer> {
        if self.archived {
            Some(NoComposer::Archived)
        } else if self.checkout_missing && self.answering.is_none() {
            Some(NoComposer::CheckoutMissing)
        } else if self.rewinding() {
            Some(NoComposer::Rewinding)
        } else {
            (self.mode != Mode::Active).then_some(NoComposer::Covered)
        }
    }

    /// Puts `references` at the composer's cursor as one edit, after any
    /// selected text rather than over it. Those the text right before or
    /// after the cursor already names aren't repeated. The composer takes
    /// focus with `focus`.
    pub fn refer(
        &mut self,
        references: &[GitReference],
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Referred, NoComposer> {
        if let Some(why) = self.no_composer() {
            return Err(why);
        }
        let editor = self.editor.read(cx);
        let text = editor.text();
        let at = editor.selected_range().end;
        let found = mentions::tokens(text);
        // A cursor put inside a reference's text goes past it.
        let at = (found.iter())
            .find(|t| t.range.start < at && at < t.range.end)
            .map_or(at, |t| t.range.end);
        let near = |t: &mentions::Found| match &t.kind {
            mentions::Token::Git(r) => Some(r.clone()),
            _ => None,
        };
        let mut last = (found.iter().rev())
            .find(|t| t.range.end <= at)
            .filter(|t| text[t.range.end..at].trim().is_empty())
            .and_then(near);
        let next = (found.iter())
            .find(|t| at <= t.range.start)
            .filter(|t| text[at..t.range.start].trim().is_empty())
            .and_then(near);
        let mut added: Vec<&GitReference> = Vec::new();
        for reference in references {
            if last.as_ref() != Some(reference) {
                added.push(reference);
                last = Some(reference.clone());
            }
        }
        if added.last().is_some_and(|r| Some(*r) == next.as_ref()) {
            added.pop();
        }
        let words: Vec<String> = added.iter().map(|r| r.text()).collect();
        if !words.is_empty() {
            self.editor.update(cx, |e, cx| e.select_range(at..at, cx));
            let words = self.set_apart(words.join(" "), cx);
            self.editor
                .update(cx, |e, cx| e.paste_text(&words, window, cx));
        }
        if focus {
            let focus = self.editor.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        }
        Ok(if words.is_empty() {
            Referred::AlreadyThere
        } else {
            Referred::Added
        })
    }
}
