//! Failures that repeat, so each is logged once until it changes.

use std::collections::HashMap;

/// The last failure of each thing tried again and again, by its key.
#[derive(Default)]
pub(crate) struct Failures(HashMap<String, String>);

impl Failures {
    /// Keeps that `key` failed with `why`; whether that isn't what it
    /// failed with last.
    pub(crate) fn is_news(&mut self, key: &str, why: &str) -> bool {
        if self.0.get(key).is_some_and(|last| last == why) {
            return false;
        }
        self.0.insert(key.to_owned(), why.to_owned());
        true
    }

    /// `key` didn't fail: its next failure is news.
    pub(crate) fn clear(&mut self, key: &str) {
        self.0.remove(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_is_news_until_it_repeats() {
        let mut failures = Failures::default();
        assert!(failures.is_news("a", "no folder"));
        assert!(!failures.is_news("a", "no folder"));
        assert!(failures.is_news("b", "no folder"));
        assert!(failures.is_news("a", "no permission"));
        assert!(!failures.is_news("a", "no permission"));
        failures.clear("a");
        assert!(failures.is_news("a", "no permission"));
        assert!(!failures.is_news("b", "no folder"));
    }
}
