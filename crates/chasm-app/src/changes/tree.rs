//! The changed files as a tree: a row for each directory, then its files
//! and directories indented under it.

use std::collections::{BTreeMap, HashSet};

/// A row of the tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TreeRow {
    Dir {
        name: String,
        /// The directory's whole path, without a trailing `/`.
        path: String,
        depth: usize,
    },
    /// The file at `index` of the list.
    File { index: usize, depth: usize },
}

/// The rows for `paths`, `/`-separated: a directory's files by name,
/// then its directories by name. A directory holding only one directory
/// is one row, `a/b`.
pub fn rows(paths: &[&str]) -> Vec<TreeRow> {
    rows_first(paths, &|_| false)
}

/// As [`rows`], with the files `first` says it of, by their index, and the
/// directories that have some before the others beside them.
pub fn rows_first(paths: &[&str], first: &dyn Fn(usize) -> bool) -> Vec<TreeRow> {
    let mut root = Node::default();
    for (index, path) in paths.iter().enumerate() {
        let mut parts: Vec<&str> = path.split('/').collect();
        let file = parts.pop().unwrap_or(path);
        let mut node = &mut root;
        for part in parts {
            node = node.dirs.entry(part).or_default();
        }
        node.files.push((file, index));
    }
    let mut out = Vec::new();
    root.walk("", 0, first, &mut out);
    out
}

/// The rows of `rows` that show, by index: none under a directory whose
/// path is in `collapsed`.
pub fn visible(rows: &[TreeRow], collapsed: &HashSet<String>) -> Vec<usize> {
    let mut out = Vec::new();
    // The depth of the collapsed directory being skipped.
    let mut hiding: Option<usize> = None;
    for (i, row) in rows.iter().enumerate() {
        let depth = row.depth();
        if hiding.is_some_and(|d| depth > d) {
            continue;
        }
        hiding = None;
        out.push(i);
        if let TreeRow::Dir { path, depth, .. } = row
            && collapsed.contains(path)
        {
            hiding = Some(*depth);
        }
    }
    out
}

/// The files under the directory at `rows[at]`, at any depth, by their
/// index in the list; none if it is a file's row.
pub fn files_under(rows: &[TreeRow], at: usize) -> impl Iterator<Item = usize> + '_ {
    let depth = match rows.get(at) {
        Some(TreeRow::Dir { depth, .. }) => Some(*depth),
        _ => None,
    };
    rows.iter()
        .skip(at + 1)
        .take_while(move |row| depth.is_some_and(|d| row.depth() > d))
        .filter_map(|row| match row {
            TreeRow::File { index, .. } => Some(*index),
            TreeRow::Dir { .. } => None,
        })
}

impl TreeRow {
    pub fn depth(&self) -> usize {
        match self {
            TreeRow::Dir { depth, .. } | TreeRow::File { depth, .. } => *depth,
        }
    }
}

#[derive(Default)]
struct Node<'a> {
    dirs: BTreeMap<&'a str, Node<'a>>,
    files: Vec<(&'a str, usize)>,
}

impl Node<'_> {
    fn has(&self, first: &dyn Fn(usize) -> bool) -> bool {
        self.files.iter().any(|(_, index)| first(*index))
            || self.dirs.values().any(|d| d.has(first))
    }

    fn walk(
        &self,
        parent: &str,
        depth: usize,
        first: &dyn Fn(usize) -> bool,
        out: &mut Vec<TreeRow>,
    ) {
        let mut files = self.files.clone();
        files.sort();
        for before in [true, false] {
            out.extend(
                (files.iter())
                    .filter(|(_, index)| first(*index) == before)
                    .map(|&(_, index)| TreeRow::File { index, depth }),
            );
            for (name, dir) in self.dirs.iter().filter(|(_, dir)| dir.has(first) == before) {
                let (mut name, mut dir) = ((*name).to_owned(), dir);
                while dir.files.is_empty()
                    && dir.dirs.len() == 1
                    && let Some((inner, only)) = dir.dirs.iter().next()
                {
                    name = format!("{name}/{inner}");
                    dir = only;
                }
                let path = match parent {
                    "" => name.clone(),
                    parent => format!("{parent}/{name}"),
                };
                out.push(TreeRow::Dir {
                    name,
                    path: path.clone(),
                    depth,
                });
                dir.walk(&path, depth + 1, first, out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::basename;

    fn shown(paths: &[&str]) -> Vec<String> {
        shown_collapsed(paths, &[])
    }

    fn shown_collapsed(paths: &[&str], collapsed: &[&str]) -> Vec<String> {
        let rows = rows(paths);
        let collapsed = collapsed.iter().map(|p| (*p).to_owned()).collect();
        visible(&rows, &collapsed)
            .into_iter()
            .map(|i| match &rows[i] {
                TreeRow::Dir { name, depth, .. } => format!("{}{name}/", "  ".repeat(*depth)),
                TreeRow::File { index, depth } => {
                    format!("{}{}", "  ".repeat(*depth), basename(paths[*index]))
                }
            })
            .collect()
    }

    #[test]
    fn files_sit_under_their_directories_after_the_top_level_ones() {
        let paths = [
            "src/b.rs",
            "Cargo.toml",
            "src/a.rs",
            "src/ui/view.rs",
            "README",
        ];
        assert_eq!(
            shown(&paths),
            [
                "Cargo.toml",
                "README",
                "src/",
                "  a.rs",
                "  b.rs",
                "  ui/",
                "    view.rs"
            ]
        );
    }

    #[test]
    fn a_directory_holding_one_directory_is_one_row() {
        let paths = [
            "crates/app/src/main.rs",
            "crates/app/src/lib.rs",
            "crates/ui/x.rs",
        ];
        assert_eq!(
            shown(&paths),
            [
                "crates/",
                "  app/src/",
                "    lib.rs",
                "    main.rs",
                "  ui/",
                "    x.rs"
            ]
        );
    }

    #[test]
    fn a_directory_knows_its_whole_path() {
        let paths = ["crates/app/src/main.rs", "crates/ui/x.rs"];
        let dirs: Vec<String> = (rows(&paths).into_iter())
            .filter_map(|row| match row {
                TreeRow::Dir { path, .. } => Some(path),
                TreeRow::File { .. } => None,
            })
            .collect();
        assert_eq!(dirs, ["crates", "crates/app/src", "crates/ui"]);
    }

    #[test]
    fn a_collapsed_directory_hides_everything_under_it() {
        let paths = [
            "crates/app/src/main.rs",
            "crates/app/src/shell/view.rs",
            "crates/ui/x.rs",
            "README",
        ];
        assert_eq!(
            shown_collapsed(&paths, &["crates/app/src"]),
            ["README", "crates/", "  app/src/", "  ui/", "    x.rs"]
        );
        assert_eq!(
            shown_collapsed(&paths, &["crates", "crates/ui"]),
            ["README", "crates/"]
        );
        // A collapsed directory inside one still collapsed when it shows.
        assert_eq!(
            shown_collapsed(&paths, &["crates/app/src/shell"]),
            [
                "README",
                "crates/",
                "  app/src/",
                "    main.rs",
                "    shell/",
                "  ui/",
                "    x.rs"
            ]
        );
    }

    #[test]
    fn the_files_under_a_directory_are_at_any_depth() {
        let paths = ["a/x.rs", "a/b/y.rs", "c/z.rs"];
        let rows = rows(&paths);
        let at = |path: &str| {
            (rows.iter())
                .position(|r| matches!(r, TreeRow::Dir { path: p, .. } if p == path))
                .unwrap()
        };
        let under = |path| {
            let mut files: Vec<usize> = files_under(&rows, at(path)).collect();
            files.sort();
            files
        };
        assert_eq!(under("a"), [0, 1]);
        assert_eq!(under("a/b"), [1]);
        assert_eq!(under("c"), [2]);
        let file = rows.iter().position(|r| matches!(r, TreeRow::File { .. }));
        assert_eq!(files_under(&rows, file.unwrap()).count(), 0);
    }
}
