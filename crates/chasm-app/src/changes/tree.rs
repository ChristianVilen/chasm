//! The changed files as a tree: a row for each directory, then its files
//! and directories indented under it.

use std::collections::BTreeMap;

/// A row of the tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TreeRow {
    Dir {
        name: String,
        depth: usize,
    },
    /// The file at `index` of the list.
    File {
        index: usize,
        depth: usize,
    },
}

/// The rows for `paths`, `/`-separated: a directory's files by name,
/// then its directories by name. A directory holding only one directory
/// is one row, `a/b`.
pub fn rows(paths: &[&str]) -> Vec<TreeRow> {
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
    root.walk(0, &mut out);
    out
}

#[derive(Default)]
struct Node<'a> {
    dirs: BTreeMap<&'a str, Node<'a>>,
    files: Vec<(&'a str, usize)>,
}

impl Node<'_> {
    fn walk(&self, depth: usize, out: &mut Vec<TreeRow>) {
        let mut files = self.files.clone();
        files.sort();
        out.extend(
            files
                .iter()
                .map(|&(_, index)| TreeRow::File { index, depth }),
        );
        for (name, mut dir) in &self.dirs {
            let mut name = (*name).to_owned();
            while dir.files.is_empty()
                && dir.dirs.len() == 1
                && let Some((inner, only)) = dir.dirs.iter().next()
            {
                name = format!("{name}/{inner}");
                dir = only;
            }
            out.push(TreeRow::Dir { name, depth });
            dir.walk(depth + 1, out);
        }
    }
}

/// The last part of `path`.
pub fn name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(paths: &[&str]) -> Vec<String> {
        rows(paths)
            .into_iter()
            .map(|row| match row {
                TreeRow::Dir { name, depth } => format!("{}{name}/", "  ".repeat(depth)),
                TreeRow::File { index, depth } => {
                    format!("{}{}", "  ".repeat(depth), name(paths[index]))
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
}
