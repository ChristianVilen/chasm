//! Walking back through earlier prompts in the composer: ↑ shows the
//! previous one, ↓ the next, and ↓ past the newest brings back the draft
//! the walk started from. The prompts are the session's own, newest first,
//! then its project's other sessions', as chasmd lists them.

use chasm_protocol::FetchId;

/// Prompts asked of chasmd for one walk.
pub(super) const LIMIT: u32 = 200;

#[derive(Default)]
pub(super) struct Recall {
    /// The prompts of the walk, newest first, once chasmd has listed them.
    prompts: Option<Vec<String>>,
    /// The fetch of the prompts, and the text and selection a ↑ pressed
    /// before they came was pressed on.
    pub(super) asked: Option<(FetchId, String, std::ops::Range<usize>)>,
    /// The prompt showing, by its place in `prompts`.
    at: Option<usize>,
    /// The draft the walk started from.
    draft: String,
}

impl Recall {
    /// Whether a recalled prompt shows as `text`: an edit made to it, or
    /// any other text, ends the walk.
    pub(super) fn showing(&self, text: &str) -> bool {
        self.at
            .and_then(|at| self.prompts.as_ref()?.get(at))
            .is_some_and(|p| p == text)
    }

    pub(super) fn walking(&self) -> bool {
        self.at.is_some()
    }

    /// The draft a walk started from, while a prompt shows in its place.
    pub(super) fn draft(&self) -> Option<&str> {
        self.walking().then_some(self.draft.as_str())
    }

    /// Whether the walk's prompts are listed.
    pub(super) fn listed(&self) -> bool {
        self.prompts.is_some()
    }

    /// Takes chasmd's list for the walk, in the editor's line endings.
    pub(super) fn listed_as(&mut self, prompts: Vec<String>) {
        let prompts = prompts.into_iter().map(|p| p.replace("\r\n", "\n"));
        self.prompts = Some(prompts.collect());
    }

    /// Forgets the walk: the next starts from a fresh list.
    pub(super) fn end(&mut self) {
        *self = Self::default();
    }

    /// Forgets the walk, giving back the draft it started from if a
    /// prompt shows in its place.
    pub(super) fn abandon(&mut self) -> Option<String> {
        let draft = self.walking().then(|| std::mem::take(&mut self.draft));
        self.end();
        draft
    }

    /// The text to show for a step back (`back`) or forward from `text`,
    /// if there is one. A walk starts with a step back, keeping `text` as
    /// its draft; a prompt the same as the draft is passed over.
    pub(super) fn step(&mut self, back: bool, text: &str) -> Option<String> {
        let prompts = self.prompts.as_ref()?;
        if !self.showing(text) {
            if !back {
                return None;
            }
            self.at = None;
            self.draft = text.to_owned();
        }
        let next = match (self.at, back) {
            (None, false) => return None,
            (None, true) => 0,
            (Some(at), true) => at + 1,
            (Some(0), false) => {
                self.at = None;
                return Some(std::mem::take(&mut self.draft));
            }
            (Some(at), false) => at - 1,
        };
        // Repeats of the draft are skipped, in the walk's direction.
        let skip = |i: &usize| prompts[*i] != self.draft;
        let found = match back {
            true => (next..prompts.len()).find(skip),
            false => (0..=next).rev().find(skip),
        };
        match found {
            Some(at) => {
                self.at = Some(at);
                Some(prompts[at].clone())
            }
            None if back => None,
            None => {
                self.at = None;
                Some(std::mem::take(&mut self.draft))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(prompts: &[&str]) -> Recall {
        let mut recall = Recall::default();
        recall.listed_as(prompts.iter().map(|p| (*p).to_owned()).collect());
        recall
    }

    #[test]
    fn up_walks_back_and_down_returns_to_the_draft() {
        let mut r = listed(&["newest", "older\nlines", "oldest"]);
        assert_eq!(r.step(true, "my draft").as_deref(), Some("newest"));
        assert!(r.walking());
        assert_eq!(r.step(true, "newest").as_deref(), Some("older\nlines"));
        assert_eq!(r.step(true, "older\nlines").as_deref(), Some("oldest"));
        // The oldest is the end.
        assert_eq!(r.step(true, "oldest"), None);
        assert_eq!(r.step(false, "oldest").as_deref(), Some("older\nlines"));
        assert_eq!(r.step(false, "older\nlines").as_deref(), Some("newest"));
        assert_eq!(r.step(false, "newest").as_deref(), Some("my draft"));
        assert!(!r.walking());
        // Down with no walk does nothing.
        assert_eq!(r.step(false, "my draft"), None);
    }

    #[test]
    fn an_edited_prompt_starts_a_new_walk_from_it() {
        let mut r = listed(&["one", "two"]);
        assert_eq!(r.step(true, "").as_deref(), Some("one"));
        assert!(!r.showing("one!"));
        // Down from the edit isn't part of a walk.
        assert_eq!(r.step(false, "one!"), None);
        assert_eq!(r.step(true, "one!").as_deref(), Some("one"));
        assert_eq!(r.step(false, "one").as_deref(), Some("one!"));
    }

    #[test]
    fn a_prompt_the_same_as_the_draft_is_passed_over() {
        let mut r = listed(&["same", "other"]);
        assert_eq!(r.step(true, "same").as_deref(), Some("other"));
        assert_eq!(r.step(false, "other").as_deref(), Some("same"));
        assert!(!r.walking());
    }

    #[test]
    fn an_abandoned_walk_gives_back_its_draft() {
        let mut r = listed(&["one", "two"]);
        assert_eq!(r.abandon(), None);
        let mut r = listed(&["one", "two"]);
        assert_eq!(r.step(true, "mine").as_deref(), Some("one"));
        assert_eq!(r.abandon().as_deref(), Some("mine"));
        assert!(!r.walking());
    }

    #[test]
    fn nothing_to_recall_leaves_the_draft() {
        let mut r = listed(&[]);
        assert_eq!(r.step(true, "draft"), None);
        assert!(!r.walking());
        let mut unlisted = Recall::default();
        assert_eq!(unlisted.step(true, ""), None);
    }
}
