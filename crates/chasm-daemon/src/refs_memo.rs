//! What git tells of a worktree's branches, kept while they, the
//! repository's config and its remotes' branches stay as they are.
//!
//! Showing a worktree's changes asks several times over which branch it
//! merges into, where it left it, and what each has committed. Files being
//! written move none of these. Each answer is kept under the `shared` count
//! of [`crate::fs_watch::Watches::diff_stamp`] taken before git ran, so one
//! read while a branch moved isn't kept as current past it. What the count
//! doesn't cover, such as the commits a caller has at hand and the
//! project's config file, is part of the key.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chasm_catalog::{Target, Tools};

use crate::Shared;
use crate::worktree_history::Sides;

/// Answers of each kind kept.
const KEPT: usize = 64;

#[derive(Default)]
pub(crate) struct Refs {
    /// What each is compared with.
    pub targets: Memo<TargetKey, Option<Target>>,
    /// The commit each branch's changes start from.
    pub bases: Memo<BaseKey, String>,
    /// The commits of each and its base.
    pub sides: Memo<SidesKey, Sides>,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct TargetKey {
    pub dir: PathBuf,
    pub branch: String,
    /// The main branch the checkout's config names.
    pub main: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct BaseKey {
    pub dir: PathBuf,
    pub head: Option<String>,
    /// What the main checkout is on.
    pub main_head: Option<String>,
    pub main_branch: Option<String>,
    pub target: Option<Target>,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct SidesKey {
    pub dir: PathBuf,
    pub tip: Option<String>,
    /// The main branch's commit, for a base that is a commit.
    pub main: Option<String>,
    /// The remote's copy of the base, where it has more.
    pub theirs: Option<String>,
    pub head: Option<String>,
    /// HEAD before the rebase under way.
    pub before: Option<String>,
}

/// The count answers about the worktree at `dir` are kept under; `None`
/// when it can't be watched. Taken before what it is to cover is read.
pub(crate) fn stamp(shared: &Shared, tools: &Tools, dir: &Path) -> Option<u64> {
    shared.watches.diff_stamp(tools, dir).ok().map(|s| s.shared)
}

/// Answers by what was asked, the least recently asked first.
pub(crate) struct Memo<K, T>(Mutex<Vec<(K, u64, T)>>);

impl<K, T> Default for Memo<K, T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<K: PartialEq, T: Clone> Memo<K, T> {
    /// The answer to `key` kept at `stamp`, else what `read` finds, kept
    /// unless it fails. Without a stamp it is always read.
    pub(crate) fn get<E>(
        &self,
        stamp: Option<u64>,
        key: K,
        read: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, E> {
        let Some(stamp) = stamp else { return read() };
        {
            let mut kept = self.0.lock().unwrap();
            if let Some(at) = kept.iter().position(|(k, s, _)| *k == key && *s == stamp) {
                let found = kept.remove(at);
                let answer = found.2.clone();
                kept.push(found);
                return Ok(answer);
            }
        }
        let answer = read()?;
        let mut kept = self.0.lock().unwrap();
        // Of two reads at once the one begun later knows more.
        if kept.iter().any(|(k, s, _)| *k == key && *s > stamp) {
            return Ok(answer);
        }
        kept.retain(|(k, _, _)| *k != key);
        kept.push((key, stamp, answer.clone()));
        if kept.len() > KEPT {
            kept.remove(0);
        }
        Ok(answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_is_kept_for_its_count_alone() {
        let memo = Memo::<&str, u32>::default();
        let get = |stamp, answer: Result<u32, ()>| memo.get(stamp, "a", || answer);
        assert_eq!(get(Some(1), Err(())), Err(()), "a failure is told");
        assert_eq!(get(Some(1), Ok(1)), Ok(1), "and isn't kept");
        assert_eq!(get(Some(1), Ok(2)), Ok(1));
        assert_eq!(memo.get(Some(1), "b", || Ok::<_, ()>(9)), Ok(9));
        assert_eq!(get(Some(2), Ok(3)), Ok(3), "the count moved");
        assert_eq!(get(None, Ok(4)), Ok(4), "nothing tells of changes");
        assert_eq!(get(Some(2), Ok(5)), Ok(3));
    }

    #[test]
    fn a_read_begun_before_a_change_replaces_none_begun_after_it() {
        let memo = Memo::<&str, u32>::default();
        let slow = memo.get(Some(1), "a", || {
            assert_eq!(memo.get(Some(2), "a", || Ok::<_, ()>(2)), Ok(2));
            Ok::<_, ()>(1)
        });
        assert_eq!(slow, Ok(1));
        assert_eq!(memo.get(Some(2), "a", || Ok::<_, ()>(3)), Ok(2));
    }
}
