/// The path of the quoted file mention `@"a path"` that `rest` starts with,
/// and the mention's length in bytes. It ends at the next quote on its
/// line. An opening quote never closed is text, also when the next quote
/// belongs to another mention: one that opens there, or a worktree's, a
/// git reference's or a GitHub item's.
pub fn quoted_path(rest: &str) -> Option<(&str, usize)> {
    let quoted = rest.strip_prefix("@\"")?;
    let close = quoted
        .find(['"', '\n'])
        .filter(|&i| quoted[i..].starts_with('"'))?;
    let path = &quoted[..close];
    let word = path.rfind(char::is_whitespace).map(|i| {
        let c = path[i..].chars().next().map_or(0, char::len_utf8);
        &quoted[i + c..]
    });
    let another = word.is_some_and(|word| {
        word.starts_with("@\"")
            || crate::WorktreeMention::parse(word).is_some()
            || crate::GitReference::parse(word).is_some()
            || crate::GithubMention::parse(word).is_some()
    });
    (!another).then_some((path, close + 3))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quote_that_belongs_to_another_mention_closes_nothing() {
        assert_eq!(quoted_path("@\"a b.md\" c"), Some(("a b.md", 9)));
        assert_eq!(quoted_path("@\"\""), Some(("", 3)));
        assert_eq!(quoted_path("@\"a @x\""), Some(("a @x", 7)));
        assert_eq!(quoted_path("@\"a"), None);
        assert_eq!(quoted_path("@\"a\nb\""), None);
        assert_eq!(quoted_path("@\"a @\"b c.md\""), None);
        let commit = crate::GitReference::commit("6c15e8d0a1b2", "fix").text();
        assert_eq!(quoted_path(&format!("@\" {commit}")), None);
    }
}
