//! Review comments on lines of a worktree's changes, and the one prompt
//! they are sent to the agent as.

/// A comment on one line of a file's changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comment {
    /// What was being reviewed, as the prompt names it: "the branch's
    /// changes", "the changes of the turn “…”".
    pub scope: String,
    pub path: String,
    /// The line's number: in the new file, or for a removed line the old.
    pub line: Option<u32>,
    /// The line was removed.
    pub removed: bool,
    /// The line as the diff shows it, its sign first.
    pub excerpt: String,
    pub text: String,
}

impl Comment {
    /// Where it is, as its file and line: `src/a.rs:42`, or
    /// `src/a.rs:7 (removed)`.
    pub fn place(&self) -> String {
        let mut out = self.path.clone();
        if let Some(line) = self.line {
            out.push_str(&format!(":{line}"));
        }
        if self.removed {
            out.push_str(" (removed)");
        }
        out
    }
}

/// `comments` as one prompt, in the order they were written: each
/// comment's place, the line it is on quoted, then what it says.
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
        out.push_str(&format!("> {}\n", comment.excerpt));
        out.push_str(comment.text.trim());
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comment(
        scope: &str,
        path: &str,
        line: u32,
        removed: bool,
        excerpt: &str,
        text: &str,
    ) -> Comment {
        Comment {
            scope: scope.into(),
            path: path.into(),
            line: Some(line),
            removed,
            excerpt: excerpt.into(),
            text: text.into(),
        }
    }

    #[test]
    fn comments_on_one_scope_name_it_once_and_keep_their_order() {
        let turn = "the changes of the turn “fix the rounding”";
        let comments = [
            comment(
                turn,
                "src/round.rs",
                42,
                false,
                "+    x.round() as i64",
                "Why not floor?",
            ),
            comment(
                turn,
                "src/old.rs",
                7,
                true,
                "-    legacy()",
                "Keep this\nfor now.\n",
            ),
        ];
        assert_eq!(
            prompt(&comments),
            "Review comments on the changes of the turn “fix the rounding”:\n\
             \n\
             src/round.rs:42\n\
             > +    x.round() as i64\n\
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
            comment("the branch's changes", "a.rs", 1, false, "+a", "one"),
            comment("the uncommitted changes", "b.rs", 2, false, "  b", "two"),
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
