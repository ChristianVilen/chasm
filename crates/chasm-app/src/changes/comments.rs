//! Review comments on lines of a worktree's changes, and the one prompt
//! they are sent to the agent as.

use chasm_protocol::ChangeScope;

use super::Prepared;
use super::review::{self, Anchor, Placed};

/// A comment on lines of a file's changes.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Comment {
    /// Tells it from the worktree's other comments.
    pub id: u64,
    /// What was being reviewed, as the prompt names it: "the branch's
    /// changes", "the changes of the turn “…”".
    pub scope: String,
    pub path: String,
    /// The path its file was renamed from, by which it is known should it be
    /// renamed again or back.
    #[serde(default)]
    pub old_path: Option<String>,
    pub anchor: Anchor,
    pub text: String,
    /// The scope its lines are of, which tells a line of a commit from the
    /// one of that number in the files now; none if it isn't known.
    #[serde(default)]
    pub home: Option<ChangeScope>,
    /// Its lines changed or went: whatever has their numbers now isn't
    /// them.
    #[serde(default)]
    pub lost: bool,
}

impl Comment {
    /// Where it is, as its file and lines: `src/a.rs:42-44`, or
    /// `src/a.rs:7 (removed)`.
    pub fn place(&self) -> String {
        format!("{}:{}", self.path, self.anchor.range)
    }

    /// Follows its lines to where they are in `new`, read in `scope`: from
    /// where they were `placed` in the rows before, which went to `rows`,
    /// or without those by their text, if it is there once.
    pub(super) fn follow(
        &mut self,
        placed: Option<(&Prepared, Placed)>,
        rows: Option<&[Option<usize>]>,
        new: &Prepared,
        scope: &ChangeScope,
    ) {
        let side = self.anchor.side;
        let found = match (placed, rows) {
            (Some((old, at)), Some(rows)) => {
                let now = |row: usize| rows.get(row).copied().flatten();
                let was = review::anchor(old, at.a, at.b, side);
                let found = (now(at.a).zip(now(at.b)))
                    .and_then(|(a, b)| review::anchor(new, a, b, side))
                    .filter(|now| was.is_some_and(|was| was.lines == now.lines));
                self.lost = found.is_none();
                found
            }
            _ => review::find(new, &self.anchor)
                .and_then(|(a, b)| review::anchor(new, a, b, side))
                .filter(|now| now.lines == self.anchor.lines),
        };
        if let Some(anchor) = found {
            (self.anchor, self.lost) = (anchor, false);
            self.home = Some(scope.clone());
        }
    }
}

/// `comments` as one prompt, in the order they were written: each
/// comment's place, the lines it is on quoted, then what it says.
pub fn prompt(comments: &[Comment]) -> String {
    let one_scope = comments
        .first()
        .filter(|first| comments.iter().all(|c| c.scope == first.scope))
        .map(|first| first.scope.as_str());
    let mut out = match one_scope {
        Some(scope) => format!("Review comments on {scope}:\n"),
        None => "Review comments on your changes:\n".to_owned(),
    };
    for comment in comments {
        out.push('\n');
        out.push_str(&comment.place());
        if one_scope.is_none() {
            out.push_str(&format!(", in {}", comment.scope));
        }
        out.push('\n');
        for line in &comment.anchor.excerpt {
            out.push_str(&format!("> {line}\n"));
        }
        out.push_str(comment.text.trim());
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comment(scope: &str, path: &str, range: &str, excerpt: &[&str], text: &str) -> Comment {
        Comment {
            id: 0,
            scope: scope.into(),
            path: path.into(),
            old_path: None,
            anchor: Anchor {
                side: None,
                first: (None, None),
                last: (None, None),
                lines: Vec::new(),
                range: range.into(),
                excerpt: excerpt.iter().map(|l| l.to_string()).collect(),
            },
            text: text.into(),
            home: None,
            lost: false,
        }
    }

    #[test]
    fn comments_on_one_scope_name_it_once_and_keep_their_order() {
        let turn = "the changes of the turn “fix the rounding”";
        let comments = [
            comment(
                turn,
                "src/round.rs",
                "41-42 (+1 removed)",
                &["-    x as i64", "+    x.round() as i64", "     }"],
                "Why not floor?",
            ),
            comment(
                turn,
                "src/old.rs",
                "7 (removed)",
                &["-    legacy()"],
                "Keep this\nfor now.\n",
            ),
        ];
        assert_eq!(
            prompt(&comments),
            "Review comments on the changes of the turn “fix the rounding”:\n\
             \n\
             src/round.rs:41-42 (+1 removed)\n\
             > -    x as i64\n\
             > +    x.round() as i64\n\
             >      }\n\
             Why not floor?\n\
             \n\
             src/old.rs:7 (removed)\n\
             > -    legacy()\n\
             Keep this\nfor now.\n"
        );
    }

    #[test]
    fn comments_on_several_scopes_name_each_ones() {
        let comments = [
            comment("the branch's changes", "a.rs", "1", &["+a"], "one"),
            comment("the uncommitted changes", "b.rs", "2", &["  b"], "two"),
        ];
        assert_eq!(
            prompt(&comments),
            "Review comments on your changes:\n\
             \n\
             a.rs:1, in the branch's changes\n> +a\none\n\
             \n\
             b.rs:2, in the uncommitted changes\n>   b\ntwo\n"
        );
    }
}
