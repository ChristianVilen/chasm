//! Finds a worktree's files by name and path, for the file picker and the
//! composer's `@`, over the paths [`crate::files`] lists.

use std::cmp::Ordering;

use chasm_core::fuzzy::{Fit, Matcher, find, positions, score};

use crate::files::Listing;

/// The most files a search finds.
pub const LIMIT: usize = 100;

/// How many of the best matches are looked at for how they match.
const WEIGHED: usize = 500;

/// Fewer paths than this are scored on one thread.
const CHUNK: usize = 8_000;

/// The most threads a search scores paths on.
const THREADS: usize = 8;

/// A match on a path's name, over one anywhere in it.
const NAME: i32 = 64;

/// A word that starts one of the path's as typed, over the same letters
/// found apart: "chat" in "chat/mod.rs", not in "chasm/tests/mod.rs".
const RUN: i32 = 64;

/// A file found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub path: String,
    /// The characters of `path` the query matched, by index.
    pub hits: Vec<usize>,
}

/// What is typed to open a file: words to find it by, and the line to open
/// it at.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    pub words: Vec<String>,
    pub line: Option<u32>,
}

impl Query {
    /// Reads `typed`: `dock.rs`, `chat dock`, `dock.rs:200` or, as
    /// compilers print, `dock.rs:200:7`. A colon typed before its number
    /// is not part of the name.
    pub fn parse(typed: &str) -> Self {
        let typed = typed.trim().trim_end_matches(':');
        let (name, line, _) = chasm_terminal_view::split_citation(typed);
        Self {
            words: name.split_whitespace().map(str::to_owned).collect(),
            line,
        }
    }
}

/// The files of `listing` that every one of `words` matches, best first,
/// at most [`LIMIT`]. A match by name is over one by path. Among equals,
/// those of `recent` come first, in its order, then the least deep and the
/// shortest. Letters scattered over a path count only while nothing
/// matches better.
pub fn search(listing: &Listing, words: &[String], recent: &[String]) -> Vec<Found> {
    let paths: Vec<&str> = listing.iter().filter(|p| !p.ends_with('/')).collect();
    let scored = |paths: &[&'_ str]| -> Vec<(i32, usize)> {
        let mut words: Vec<Word> = words.iter().map(|w| Word::new(w)).collect();
        (paths.iter().enumerate())
            .filter_map(|(ix, path)| {
                let total = words.iter_mut().try_fold(0i32, |total, word| {
                    Some(total.saturating_add(word.score(path)?))
                })?;
                Some((total, ix))
            })
            .collect()
    };
    let threads = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(THREADS)
        .min(paths.len().div_ceil(CHUNK))
        .max(1);
    let each = paths.len().div_ceil(threads).max(1);
    let mut matched: Vec<(i32, &str)> = std::thread::scope(|scope| {
        let parts: Vec<_> = (paths.chunks(each))
            .map(|part| (part, scope.spawn(move || scored(part))))
            .collect();
        (parts.into_iter())
            .flat_map(|(part, found)| {
                let found = found.join().unwrap_or_default();
                found.into_iter().map(move |(score, ix)| (score, part[ix]))
            })
            .collect()
    });
    let depth = |p: &str| p.matches('/').count();
    let used = |p: &str| recent.iter().position(|r| r == p).unwrap_or(usize::MAX);
    let order = |(a, pa): &(i32, &str), (b, pb): &(i32, &str)| -> Ordering {
        b.cmp(a)
            .then_with(|| used(pa).cmp(&used(pb)))
            .then_with(|| depth(pa).cmp(&depth(pb)))
            .then_with(|| pa.len().cmp(&pb.len()))
            .then_with(|| pa.cmp(pb))
    };
    if matched.len() > WEIGHED {
        matched.select_nth_unstable_by(WEIGHED, order);
        matched.truncate(WEIGHED);
    }
    matched.sort_unstable_by(order);
    let close: Vec<bool> = (matched.iter())
        .map(|(_, path)| words.iter().all(|word| !scattered(word, path)))
        .collect();
    let any_close = close.contains(&true);
    (matched.into_iter().zip(close))
        .filter(|(_, close)| *close || !any_close)
        .take(LIMIT)
        .map(|((_, path), _)| {
            let mut hits: Vec<usize> = (words.iter())
                .flat_map(|word| path_hits(word, path))
                .collect();
            hits.sort_unstable();
            hits.dedup();
            Found {
                path: path.to_owned(),
                hits,
            }
        })
        .collect()
}

/// A typed word to match files' paths with.
struct Word<'a> {
    text: &'a str,
    whole: Matcher,
    /// What follows its last `/`.
    name: Option<Matcher>,
}

impl<'a> Word<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            whole: Matcher::new(text),
            name: (text.rsplit_once('/'))
                .filter(|(_, name)| !name.is_empty())
                .map(|(_, name)| Matcher::new(name)),
        }
    }

    /// How well it matches a file's path: as [`path_score`], with a word of
    /// the path it starts counting over letters found apart, and what
    /// follows its last `/` counting as the file's name.
    fn score(&mut self, path: &str) -> Option<i32> {
        let found = path_score(&mut self.whole, path)?;
        let run = if starts_a_word(self.text, path) {
            RUN
        } else {
            0
        };
        let named = (self.name.as_mut())
            .and_then(|name| name.score(crate::paths::basename(path)))
            .unwrap_or(0);
        Some(found.saturating_add(run).saturating_add(named))
    }
}

/// Whether one of `path`'s words starts with `word`, ignoring ASCII case.
fn starts_a_word(word: &str, path: &str) -> bool {
    let mut before = None;
    path.char_indices().any(|(at, c)| {
        let starts = before
            .is_none_or(|b: char| !b.is_alphanumeric() || (b.is_lowercase() && c.is_uppercase()));
        before = Some(c);
        starts && (path.get(at..at + word.len())).is_some_and(|run| run.eq_ignore_ascii_case(word))
    })
}

/// Whether `word`, or one of its parts around a `/`, is only found in
/// `path` letter by letter, some of them inside words.
fn scattered(word: &str, path: &str) -> bool {
    let loose = |part: &str, text: &str| find(part, text).is_none_or(|f| f.fit == Fit::Scattered);
    let name = crate::paths::basename(path);
    (word.split('/').filter(|part| !part.is_empty()))
        .any(|part| loose(part, path) && loose(part, name))
}

/// How well `query` matches `path`: its name scores higher than the rest.
pub fn path_score(query: &mut Matcher, path: &str) -> Option<i32> {
    // The name is part of the path, so what the path lacks it lacks too.
    let whole = query.score(path)?;
    if query.has('/') {
        return Some(whole);
    }
    let name = crate::paths::basename(path.trim_end_matches('/'));
    Some(match query.score(name) {
        Some(s) if whole > s => whole,
        Some(s) => s + NAME,
        None => whole,
    })
}

/// Which characters of `path` [`path_score`] matched `query` to.
pub fn path_hits(query: &str, path: &str) -> Vec<usize> {
    let trimmed = path.trim_end_matches('/');
    let (dir, name) = trimmed.rsplit_once('/').unwrap_or(("", trimmed));
    let base = if dir.is_empty() {
        0
    } else {
        dir.chars().count() + 1
    };
    if !query.contains('/') {
        let whole = score(query, path);
        if let Some(s) = score(query, name)
            && whole.is_none_or(|w| w <= s)
        {
            return positions(query, name)
                .into_iter()
                .map(|i| i + base)
                .collect();
        }
    }
    positions(query, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listing(paths: &[&str]) -> Listing {
        Listing::new(paths.iter().map(|p| p.to_string()).collect(), Vec::new())
    }

    fn found(paths: &[&str], typed: &str) -> Vec<String> {
        let words = Query::parse(typed).words;
        (search(&listing(paths), &words, &[]).into_iter())
            .map(|f| f.path)
            .collect()
    }

    #[test]
    fn a_query_reads_words_and_a_line() {
        let read = |typed: &str| {
            let q = Query::parse(typed);
            (q.words.join("|"), q.line)
        };
        assert_eq!(read(" chat  dock "), ("chat|dock".into(), None));
        assert_eq!(read("dock.rs:200"), ("dock.rs".into(), Some(200)));
        assert_eq!(read("dock.rs:200:7"), ("dock.rs".into(), Some(200)));
        // On the way to a line.
        assert_eq!(read("dock.rs:"), ("dock.rs".into(), None));
        assert_eq!(read(""), (String::new(), None));
    }

    #[test]
    fn names_come_before_paths_and_words_match_in_any_order() {
        let repo = [
            "app/",
            "app/chat/",
            "app/chat/dock.rs",
            "app/chat/mod.rs",
            "app/chat/subagent_dock.rs",
            "app/chat/tests/dock_keys.rs",
            "app/shell/keys.rs",
            "chasm/tests/mod.rs",
            "daemon/src/checkpoints.rs",
            "engine/browser/helper.c",
            "model/config/keys.rs",
        ];
        assert_eq!(
            found(&repo, "dock.rs"),
            [
                "app/chat/dock.rs",
                "app/chat/subagent_dock.rs",
                "app/chat/tests/dock_keys.rs"
            ]
        );
        assert_eq!(found(&repo, "browser helper"), ["engine/browser/helper.c"]);
        assert_eq!(found(&repo, "keys config"), ["model/config/keys.rs"]);
        assert_eq!(found(&repo, "chat mod")[0], "app/chat/mod.rs");
        assert_eq!(found(&repo, "chat/mod")[0], "app/chat/mod.rs");
        assert_eq!(found(&repo, "app/keys.rs")[0], "app/shell/keys.rs");
        // Directories aren't files to open.
        assert!(found(&repo, "chat").iter().all(|p| !p.ends_with('/')));
        assert!(found(&repo, "nothing").is_empty());
        // Scattered letters find something when nothing else does.
        assert_eq!(found(&repo, "ckpints"), ["daemon/src/checkpoints.rs"]);
    }

    #[test]
    fn among_equals_the_one_opened_last_comes_first() {
        let repo = listing(&["a/keys.rs", "b/keys.rs", "c/keys.rs", "keys_old.rs"]);
        let recent = ["keys_old.rs".to_owned(), "c/keys.rs".to_owned()];
        let paths: Vec<_> = (search(&repo, &["keys.rs".to_owned()], &recent).into_iter())
            .map(|f| f.path)
            .collect();
        assert_eq!(
            paths,
            ["c/keys.rs", "a/keys.rs", "b/keys.rs", "keys_old.rs"]
        );
    }

    #[test]
    fn what_matched_is_marked_in_the_whole_path() {
        let found = search(
            &listing(&["é/chat/mod.rs"]),
            &["mod".to_owned(), "chat".to_owned()],
            &[],
        );
        assert_eq!(found[0].hits, [2, 3, 4, 5, 7, 8, 9]);
    }

    /// Enough paths that several threads score them.
    #[test]
    fn a_long_list_is_searched_whole() {
        let mut paths: Vec<String> = (0..CHUNK * 3).map(|n| format!("src/m{n}/lib.rs")).collect();
        paths.push("zzz/needle.rs".into());
        let found = search(
            &Listing::new(paths, Vec::new()),
            &["needle".to_owned()],
            &[],
        );
        assert_eq!(found[0].path, "zzz/needle.rs");
    }
}
