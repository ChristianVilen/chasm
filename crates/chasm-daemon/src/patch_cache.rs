//! The patches of a scope's files, read from one diff of the whole scope
//! and kept while the worktree's files stay as they were.
//!
//! The first patch asked of a scope reads every file's changes with one
//! `git diff`; the rest are cut out of it, so picking file after file in a
//! review costs the first pick. What was read is kept under the count of
//! [`crate::fs_watch::Watches::stamp`] taken before git ran: a change to the
//! files, the index or the branches moves the count, and a patch asked
//! after it reads the scope again. A change made while git ran moves it
//! too, so what was read is never kept as current past it. The branch's
//! changes are kept under the main branch the config names as well, which
//! can change with the count as it was.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use chasm_catalog::changes::ScopeDiff;
use chasm_protocol::{ChangeScope, FilePatch, WorktreeRef};

/// Scopes kept at once.
const SCOPES: usize = 16;
/// Bytes of git's output kept across scopes; the least recently asked go
/// first.
const BYTES: usize = 64 << 20;

/// What a scope's patches are kept under.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct Key {
    pub worktree: WorktreeRef,
    pub scope: ChangeScope,
    pub ignore_whitespace: bool,
}

/// A file's patch as asked: its path and the path it had before a rename
/// or copy.
pub(crate) type File = (String, Option<String>);

/// A scope as read at one count of its worktree's changes.
pub(crate) struct Read {
    /// The worktree's change count when it was read.
    pub stamp: u64,
    /// The main branch the worktree's config named before it was read, for
    /// the branch's changes, whose base can come from it.
    pub main: Option<String>,
    /// The scope ends at a checkpoint or a commit, not at the files now:
    /// what it holds can't change, whatever the count.
    pub ended: bool,
    /// `None` when the scope's diff was too large to keep: its files are
    /// read one at a time.
    pub diff: Option<ScopeDiff>,
    /// Patches cut out of `diff` already, as answered.
    pub cut: HashMap<File, FilePatch>,
}

/// The scope's place in the cache. Whoever finds it empty or out of date
/// reads it under the lock, so patches asked together read it once.
#[derive(Default)]
pub(crate) struct Slot {
    pub read: Mutex<Option<Read>>,
    bytes: AtomicUsize,
}

impl Slot {
    /// Keeps `read`, counting its bytes against the cache's.
    pub(crate) fn keep(&self, guard: &mut Option<Read>, read: Read) {
        let bytes = read.diff.as_ref().map_or(0, ScopeDiff::len);
        self.bytes.store(bytes, Ordering::Relaxed);
        *guard = Some(read);
    }
}

/// The files of an ended scope, as listed.
pub(crate) type Listed = (Vec<chasm_protocol::ChangedFile>, u32);

/// Lists kept.
const LISTS: usize = 64;

#[derive(Default)]
pub(crate) struct PatchCache {
    /// Least recently asked first.
    slots: Mutex<Vec<(Key, Arc<Slot>)>>,
    /// The files of the scopes that end at a checkpoint or a commit: a
    /// turn that another began after keeps its files for good, and so
    /// does a range of commits.
    lists: Mutex<Vec<(Key, Listed)>>,
}

impl PatchCache {
    /// The files of the ended scope `key`, as kept.
    pub(crate) fn listed(&self, key: &Key) -> Option<Listed> {
        let mut lists = self.lists.lock().unwrap();
        let at = lists.iter().position(|(k, _)| k == key)?;
        let kept = lists.remove(at);
        let found = kept.1.clone();
        lists.push(kept);
        Some(found)
    }

    /// Keeps the files of the ended scope `key`.
    pub(crate) fn keep_listed(&self, key: Key, listed: Listed) {
        let mut lists = self.lists.lock().unwrap();
        lists.retain(|(k, _)| *k != key);
        lists.push((key, listed));
        while lists.len() > LISTS {
            lists.remove(0);
        }
    }

    /// The slot of `key`, made if there is none, now the most recent.
    pub(crate) fn slot(&self, key: &Key) -> Arc<Slot> {
        let mut slots = self.slots.lock().unwrap();
        let slot = match slots.iter().position(|(k, _)| k == key) {
            Some(at) => slots.remove(at),
            None => (key.clone(), Arc::default()),
        };
        let found = slot.1.clone();
        slots.push(slot);
        // The slot asked now stays, whatever its size.
        while slots.len() > SCOPES || (slots.len() > 1 && Self::held(&slots) > BYTES) {
            slots.remove(0);
        }
        found
    }

    fn held(slots: &[(Key, Arc<Slot>)]) -> usize {
        slots
            .iter()
            .map(|(_, s)| s.bytes.load(Ordering::Relaxed))
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: u64) -> Key {
        Key {
            worktree: WorktreeRef {
                project: chasm_protocol::ProjectId(format!("p{n}")),
                path: "/w".into(),
            },
            scope: ChangeScope::Uncommitted {},
            ignore_whitespace: false,
        }
    }

    #[test]
    fn the_least_recently_asked_scope_goes_first() {
        let cache = PatchCache::default();
        let first = cache.slot(&key(0));
        let second = cache.slot(&key(1));
        for n in 2..SCOPES as u64 {
            cache.slot(&key(n));
        }
        // Asked again, the first is the most recent, so the second goes
        // when one more comes.
        assert!(Arc::ptr_eq(&first, &cache.slot(&key(0))));
        cache.slot(&key(100));
        assert!(Arc::ptr_eq(&first, &cache.slot(&key(0))));
        assert!(!Arc::ptr_eq(&second, &cache.slot(&key(1))));
    }
}

#[cfg(test)]
mod list_tests {
    use super::*;

    fn key(n: u64) -> Key {
        Key {
            worktree: WorktreeRef {
                project: chasm_protocol::ProjectId("p".into()),
                path: format!("/w{n}"),
            },
            scope: ChangeScope::Uncommitted {},
            ignore_whitespace: false,
        }
    }

    #[test]
    fn a_kept_list_comes_back_and_the_oldest_goes_first() {
        let cache = PatchCache::default();
        assert!(cache.listed(&key(0)).is_none());
        cache.keep_listed(key(0), (Vec::new(), 3));
        assert_eq!(cache.listed(&key(0)).map(|l| l.1), Some(3));
        for n in 1..=LISTS as u64 {
            cache.keep_listed(key(n), (Vec::new(), 0));
        }
        assert!(cache.listed(&key(0)).is_none());
        assert!(cache.listed(&key(LISTS as u64)).is_some());
    }
}
