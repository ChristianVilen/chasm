//! The secrets that were entered on the device, to be found again where an
//! app shows or logs them.
//!
//! They are kept in memory only, so a later shim doesn't know them, and only
//! those entered as text are known: what a user types key by key is never
//! put together.
//!
//! An app that logs a field at every key logs the beginnings of a secret
//! too. Those aren't looked for: `password1` begins with a word that is in
//! any log of a sign-in.

use std::collections::VecDeque;
use std::ops::Range;
use std::sync::{Arc, Mutex, MutexGuard};

use chasm_device_protocol::folded;

use crate::backend::TextFocus;
use crate::clock::lock;

pub(crate) const REDACTED: &str = "[redacted]";
/// How many certain secrets are remembered: more than anyone enters in the
/// life of a shim, and few enough to look for in every text.
const MAX_SURE: usize = 256;
/// How many texts are remembered that may be secrets.
const MAX_POSSIBLE: usize = 32;
/// A shorter secret is only found where it is all of a text: as part of
/// one it would match everywhere.
const MIN_PART: usize = 4;
/// Up to this length a secret is found where it overlaps itself.
const MAX_OVERLAPPING: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Certainty {
    /// It went into a secure field, or whoever entered it said so.
    Sure,
    /// It went where nobody could tell. Most such texts are no secrets.
    Possible,
}

impl Certainty {
    /// Of text that `focus` hides.
    pub fn of(focus: TextFocus) -> Self {
        match focus {
            TextFocus::Secure { .. } => Certainty::Sure,
            TextFocus::Plain | TextFocus::Unknown => Certainty::Possible,
        }
    }
}

/// The secrets of one shim. Clones share them.
#[derive(Clone, Default)]
pub struct Secrets(Arc<Mutex<Known>>);

/// The two kinds are apart so that no number of possible ones pushes out a
/// certain one.
#[derive(Default)]
pub(crate) struct Known {
    sure: Recent,
    possible: Recent,
}

/// Texts, the one entered last at the end.
#[derive(Default)]
struct Recent(VecDeque<String>);

impl Secrets {
    /// Looks for `text` from here on. To be called before the device gets
    /// it, so that nothing the app makes of it comes first.
    pub fn learn(&self, text: &str, certainty: Certainty) {
        // Apps drop the space or line end that is pasted with a password.
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let mut known = self.known();
        let known_sure = known.sure.forget(text);
        known.possible.forget(text);
        if known_sure || certainty == Certainty::Sure {
            known.sure.push(text, MAX_SURE);
        } else {
            known.possible.push(text, MAX_POSSIBLE);
        }
    }

    /// Whether `text` shows a certain secret. A possible one doesn't count:
    /// it may be a word that is on every screen.
    pub fn shows(&self, text: &str) -> bool {
        let known = self.known();
        known.sure.0.iter().any(|s| !places(text, s).is_empty())
    }

    pub(crate) fn known(&self) -> MutexGuard<'_, Known> {
        lock(&self.0)
    }
}

impl Known {
    fn all(&self) -> impl Iterator<Item = &str> {
        let all = self.sure.0.iter().chain(&self.possible.0);
        all.map(String::as_str)
    }

    /// Replaces every secret in `text`, the certain and the possible. It
    /// must be whole: of a secret that was cut the rest isn't found.
    pub fn hide(&self, text: &mut String) {
        replace(text, self.all());
    }

    /// Whether `text` gives a secret away in part or in other letters: words
    /// that an agent looks for on the screen are compared without regard to
    /// case, and may be only the beginning of what it typed.
    pub fn is_told_by(&self, text: &str) -> bool {
        let text = folded(text);
        let tells = |secret: &str| {
            let secret = folded(secret);
            let part = text.chars().count() >= MIN_PART && secret.contains(&text);
            part || secret == text || secret.len() >= MIN_PART && text.contains(&secret)
        };
        !text.is_empty() && self.all().any(tells)
    }

    /// As [`hide`](Self::hide), in a text that is JSON or has JSON in it.
    pub fn hide_in_json(&self, text: &mut String) {
        let escaped: Vec<String> = self
            .all()
            .flat_map(|secret| {
                let quoted = serde_json::Value::from(secret).to_string();
                let bare = quoted[1..quoted.len() - 1].to_owned();
                // Apple's writer escapes these too.
                let slashes = bare.replace('/', "\\/");
                [bare, slashes]
            })
            .collect();
        let escaped = escaped.iter().map(String::as_str);
        replace(text, self.all().chain(escaped));
    }
}

impl Recent {
    /// Whether it was there.
    fn forget(&mut self, text: &str) -> bool {
        let at = self.0.iter().position(|t| t == text);
        at.is_some_and(|at| self.0.remove(at).is_some())
    }

    fn push(&mut self, text: &str, max: usize) {
        if self.0.len() == max {
            self.0.pop_front();
        }
        self.0.push_back(text.to_owned());
    }
}

/// Replaces what any of `secrets` covers. Those that overlap or touch are
/// replaced as one, so that none leaves a part of another.
fn replace<'a>(text: &mut String, secrets: impl Iterator<Item = &'a str>) {
    let mut found: Vec<_> = secrets.flat_map(|s| places(text, s)).collect();
    if found.is_empty() {
        return;
    }
    // What was replaced before counts too, or a secret that is part of the
    // mark would mark it again.
    found.extend(places(text, REDACTED));
    found.sort_unstable_by_key(|r| r.start);
    let mut merged: Vec<Range<usize>> = Vec::new();
    for range in found {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    let mut hidden = String::with_capacity(text.len());
    let mut from = 0;
    for range in merged {
        hidden.push_str(&text[from..range.start]);
        hidden.push_str(REDACTED);
        from = range.end;
    }
    hidden.push_str(&text[from..]);
    *text = hidden;
}

/// Where `secret` is in `text`.
fn places(text: &str, secret: &str) -> Vec<Range<usize>> {
    let mut places = Vec::new();
    if secret.len() < MIN_PART {
        if text.trim() == secret {
            places.push(0..text.len());
        }
        return places;
    }
    // The next may begin within this one. In a long one that would take
    // time by the square of its length, for a text nobody has as a secret.
    let step = match secret.chars().next() {
        Some(first) if secret.len() <= MAX_OVERLAPPING => first.len_utf8(),
        _ => secret.len(),
    };
    let mut from = 0;
    while let Some(at) = text[from..].find(secret) {
        let start = from + at;
        places.push(start..start + secret.len());
        from = start + step;
    }
    places
}

#[cfg(test)]
mod tests {
    use super::*;

    fn knowing(sure: &[&str]) -> Secrets {
        let secrets = Secrets::default();
        for text in sure {
            secrets.learn(text, Certainty::Sure);
        }
        secrets
    }

    fn hidden(secrets: &Secrets, text: &str) -> String {
        let mut text = text.to_owned();
        secrets.known().hide(&mut text);
        text
    }

    #[test]
    fn hiding_again_changes_nothing() {
        let secrets = knowing(&["redacted", "acte", "hunter2"]);
        let once = hidden(&secrets, "pass hunter2, redacted");
        assert_eq!(once, "pass [redacted], [redacted]");
        assert_eq!(hidden(&secrets, &once), once);
    }

    #[test]
    fn a_short_secret_is_only_found_alone() {
        let secrets = knowing(&["123", "ü"]);
        assert_eq!(hidden(&secrets, "123"), REDACTED);
        assert_eq!(hidden(&secrets, " 123\n"), REDACTED);
        assert_eq!(hidden(&secrets, "ü"), REDACTED);
        assert_eq!(hidden(&secrets, "1234 für 123"), "1234 für 123");
    }

    #[test]
    fn what_was_pasted_with_a_password_isnt_part_of_it() {
        let secrets = knowing(&["hunter2\n", "  \n"]);
        assert_eq!(hidden(&secrets, "got hunter2."), "got [redacted].");
        assert_eq!(hidden(&secrets, "a  \nb"), "a  \nb");
    }

    #[test]
    fn a_secret_is_found_as_json_has_it() {
        let secrets = knowing(&[r#"a"b/c\d"#]);
        for json in [
            r#"{"why":"bad a\"b/c\\d"}"#,
            r#"{"why":"bad a\"b\/c\\d"}"#,
            r#"{"why":"bad a"b/c\d"}"#,
        ] {
            let mut text = json.to_owned();
            secrets.known().hide_in_json(&mut text);
            assert_eq!(text, r#"{"why":"bad [redacted]"}"#);
        }
    }

    #[test]
    fn only_newer_texts_as_sure_as_itself_push_one_out() {
        let secrets = knowing(&["password"]);
        secrets.learn("pasted", Certainty::Possible);
        for i in 0..MAX_POSSIBLE - 1 {
            secrets.learn(&format!("word {i}"), Certainty::Possible);
        }
        assert_eq!(hidden(&secrets, "pasted"), REDACTED);
        // Entered again, it is the latest.
        secrets.learn("pasted", Certainty::Possible);
        secrets.learn("one more", Certainty::Possible);
        assert_eq!(hidden(&secrets, "pasted"), REDACTED);
        assert_eq!(hidden(&secrets, "word 0"), "word 0");
        for i in 0..MAX_SURE - 1 {
            secrets.learn(&format!("secret {i}"), Certainty::Sure);
        }
        assert_eq!(hidden(&secrets, "password"), REDACTED);
        secrets.learn("password", Certainty::Sure);
        secrets.learn("the last", Certainty::Sure);
        assert_eq!(hidden(&secrets, "password"), REDACTED);
        assert_eq!(hidden(&secrets, "secret 0"), "secret 0");
    }

    #[test]
    fn a_certain_secret_stays_one_wherever_it_is_entered_next() {
        let secrets = knowing(&["password"]);
        secrets.learn("password", Certainty::Possible);
        secrets.learn("Home", Certainty::Possible);
        assert!(secrets.shows("my password"));
        assert!(!secrets.shows("Home"));
        assert_eq!(hidden(&secrets, "Home"), REDACTED);
        secrets.learn("Home", Certainty::Sure);
        assert!(secrets.shows("Home"));
    }
}
