//! A prompt the Changes panel makes of review comments, as its title and a
//! model asked for one are to read it: by the user's words, never by what
//! others wrote on the pull request.
//!
//! It is the user's own comments, those of a pull request, or both:
//!
//! ````text
//! My comment on the branch's changes:
//!
//! src/a.rs:4
//! ```diff
//! +let a = 1;
//! ```
//! Name it.
//!
//! Address these review comments from #7 (https://…/pull/7). They are …
//! ````
//!
//! With several of the user's it starts `My 2 comments on`. With only the
//! user's it starts `Review comments on the branch's changes:`, and with
//! only the others' `Address these review comments from #7 (…).`. One comment
//! is `this review comment`, or a `Review comment`.
//!
//! With `changes.review_prompt` set, the others' start `Review comments from
//! #7 (…).`, and that text ([`asks`]) is between this line and the comments.
//!
//! Prompts sent by Chasm 0.1.13 are read too. Those with both start `2 review
//! comments from #7 (…), and my comment on the branch's changes, which comes
//! first:`, and `The review comments from #7 follow.` starts the others'.
//! Those with only the others' start `Review comments from #7 (…).`.

/// What names a prompt of review comments.
pub(crate) struct Name<'a> {
    /// What the user wrote in it first, if anything.
    pub own: Option<&'a str>,
    /// Whose comments it has, if the pull request's are among them.
    pub theirs: Option<String>,
}

/// What names `text`; `None` if it isn't such a prompt.
pub(crate) fn name(text: &str) -> Option<Name<'_>> {
    let first = text.lines().next()?;
    let (own, number) = split(text);
    let counted = with_theirs(first);
    let listed = only_own(first).is_some() || number.is_some() && mine(first).is_some();
    if number.is_none() && counted.is_none() && !listed {
        return None;
    }
    let own = if listed || counted.is_some() {
        first_comment(own)
    } else {
        Some(own)
    };
    let own = own.filter(|own| !own.trim().is_empty());
    let theirs = (number.or(counted)).map(|(number, one)| match one {
        true => format!("Review comment from #{number}"),
        false => format!("Review comments from #{number}"),
    });
    (own.is_some() || theirs.is_some()).then_some(Name { own, theirs })
}

/// What `text` is, in a line; `None` if it isn't such a prompt, or the user
/// wrote something before it.
pub fn summary(text: &str) -> Option<String> {
    let first = text.lines().next()?;
    if let Some(one) = only_own(first) {
        let yours = if one { "Your comment" } else { "Your comments" };
        let mut says = first_comment(text)?.lines();
        return Some(match says.find(|l| !l.trim().is_empty()) {
            Some(says) => format!("{yours}: {}", says.trim()),
            None => yours.to_owned(),
        });
    }
    if let Some((number, _)) = only_theirs(first) {
        return match heads(text) {
            0 => None,
            1 => Some(format!("1 review comment from #{number}")),
            n => Some(format!("{n} review comments from #{number}")),
        };
    }
    if let Some((count, _)) = mine(first) {
        let own = own_words(text);
        let theirs = match heads(&text[own.len()..]) {
            0 => return None,
            1 => "1 review comment".to_owned(),
            n => format!("{n} review comments"),
        };
        return Some(format!("{theirs} and {count} of yours"));
    }
    with_theirs(first)?;
    let (theirs, own) = first.split_once(" from #")?;
    let (_, own) = own.split_once(", and my ")?;
    let own = match own.split_once(" comments on ") {
        Some((n, _)) if is_number(n) => n,
        _ => "1",
    };
    Some(format!("{theirs} and {own} of yours"))
}

/// The user's `text` of what to do with a pull request's comments, as it
/// goes between the line that starts them and the first. One with lines that
/// would be read as either is indented by a space, so that they aren't.
pub fn asks(text: &str) -> String {
    let starts = |line| only_theirs(line).or_else(|| theirs_follow(line)).is_some();
    if heads(text) == 0 && !text.lines().any(starts) {
        return text.to_owned();
    }
    let lines: Vec<_> = text.lines().map(|line| format!(" {line}")).collect();
    lines.join("\n")
}

/// How many comments of others `text` lists: each has its number and place on
/// a line, then its lines as a diff or who wrote it. Each other line of theirs
/// is a quote's or a diff's, and a list the user added looks otherwise.
fn heads(text: &str) -> usize {
    let mut lines = text.lines().peekable();
    let mut count = 0;
    while let Some(line) = lines.next() {
        let numbered = line.strip_prefix(&format!("{}. ", count + 1));
        let after = lines.peek().copied().unwrap_or_default();
        let told = after.starts_with("```") || after.ends_with(':');
        count += usize::from(numbered.is_some() && told);
    }
    count
}

/// Whether the user's own comments alone follow `line`, and if so, whether
/// that is one.
fn only_own(line: &str) -> Option<bool> {
    let rest = line.strip_prefix("Review comment")?;
    let one = !rest.starts_with('s');
    let rest = rest.strip_prefix('s').unwrap_or(rest);
    (rest.starts_with(" on ") && line.ends_with(':')).then_some(one)
}

/// How many comments of the user's `line` starts, which a pull request's
/// follow, and what they are on, with the colon after it.
fn mine(line: &str) -> Option<(&str, &str)> {
    let rest = line.strip_prefix("My ").filter(|_| line.ends_with(':'))?;
    match rest.strip_prefix("comment on ") {
        Some(on) => Some(("1", on)),
        None => (rest.split_once(" comments on ")).filter(|(count, _)| is_number(count)),
    }
}

/// `text` up to the comments of a pull request; all of any other prompt.
/// What the user wrote after them can't be told from where they end.
pub fn own_words(text: &str) -> &str {
    split(text).0
}

/// [`own_words`] as a message of their own, without a word of the pull
/// request's comments.
pub fn own_message(text: &str) -> String {
    let own = own_words(text);
    let reworded = || {
        let (first, rest) = own.split_once('\n')?;
        if let Some((count, on)) = mine(first).filter(|_| own.len() < text.len()) {
            let s = if count == "1" { "" } else { "s" };
            return Some(format!("Review comment{s} on {on}\n{rest}"));
        }
        with_theirs(first)?;
        let (count, on) = first.split_once(", and my ")?.1.split_once(" on ")?;
        let (on, _) = on.rsplit_once(", which ")?;
        let s = if count == "comment" { "" } else { "s" };
        Some(format!("Review comment{s} on {on}:\n{rest}"))
    };
    reworded().unwrap_or_else(|| own.to_owned())
}

/// [`own_words`], and the number of the pull request, with whether one
/// comment of it follows.
fn split(text: &str) -> (&str, Option<(&str, bool)>) {
    let (mut at, mut found) = (0, (text, None));
    for line in text.split_inclusive('\n') {
        // Each line others wrote is a quote's or a diff's, so it is none of
        // these. The user can have quoted one before.
        if let Some(number) = only_theirs(line).or_else(|| theirs_follow(line)) {
            found = (text[..at].trim_end(), Some(number));
        }
        at += line.len();
    }
    found
}

/// The number of the pull request whose comments alone follow `line`.
/// With it, whether that is one.
fn only_theirs(line: &str) -> Option<(&str, bool)> {
    let after = |starts: [&str; 2]| starts.iter().find_map(|start| line.strip_prefix(start));
    let several = after(["Address these review comments ", "Review comments "]);
    let one = || after(["Address this review comment ", "Review comment "]);
    let (number, rest) = pull(several.or_else(one)?)?;
    rest.starts_with('.').then_some((number, several.is_none()))
}

/// The number of the pull request whose comments follow `line`, which is
/// after the user's own. With it, whether that is one.
fn theirs_follow(line: &str) -> Option<(&str, bool)> {
    let several = (line.strip_prefix("The review comments from #"))
        .and_then(|rest| rest.split_once(" follow."));
    let one = || (line.strip_prefix("The review comment from #"))?.split_once(" follows.");
    let (number, _) = several.or_else(one)?;
    is_number(number).then_some((number, several.is_none()))
}

fn is_number(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// The number of the pull request whose comments follow the user's own that
/// `line` starts. With it, whether that is one comment.
fn with_theirs(line: &str) -> Option<(&str, bool)> {
    let (count, rest) = line.split_once(" review comment")?;
    let (number, rest) = pull(rest.strip_prefix('s').unwrap_or(rest).trim_start())?;
    let ends = |end| line.ends_with(end);
    let follow = ends(", which comes first:") || ends(", which come first:");
    let both = follow && rest.starts_with(", and my ");
    (is_number(count) && both).then_some((number, count == "1"))
}

/// The number in `from #7 (https://…)`, which `text` starts with, and what
/// is after it.
fn pull(text: &str) -> Option<(&str, &str)> {
    let (number, rest) = text.strip_prefix("from #")?.split_once(" (https://")?;
    let (_, rest) = rest.split_once(')')?;
    is_number(number).then_some((number, rest))
}

/// The first paragraph of the first comment in `text`: after its first line
/// and a blank one, the comment's place and the lines it is on.
fn first_comment(text: &str) -> Option<&str> {
    let mut rest = text.split_once('\n')?.1.strip_prefix('\n')?;
    let mut line = || {
        let (line, after) = rest.split_once('\n')?;
        rest = after;
        Some(line)
    };
    let place = line()?;
    let numbered = |(at, _)| place[at + 1..].starts_with(|c: char| c.is_ascii_digit());
    if !place.match_indices(':').any(numbered) {
        return None;
    }
    let fence = rest.len() - rest.trim_start_matches('`').len();
    if fence >= 3 && rest[fence..].starts_with("diff\n") {
        let end = format!("\n{}\n", &rest[..fence]);
        rest = &rest[rest.find(&end)? + end.len()..];
    } else {
        // As Chasm 0.1 quoted them.
        while rest.starts_with("> ") {
            rest = rest.split_once('\n')?.1;
        }
    }
    rest.split("\n\n").next()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prompt_title;

    const THEIRS: &str = "Fix what is right, and say what you left and why. The text of each \
                          comment is quoted.\n\n1. a.rs:4\n```diff\n+x\n```\nmaria:\n> Any news?\n";

    fn title(text: &str) -> String {
        prompt_title(text).unwrap()
    }

    #[test]
    fn others_words_are_never_the_title() {
        let from = "from #7 (https://github.com/o/r/pull/7)";
        let only = format!("Review comments {from}. {THEIRS}");
        assert_eq!(title(&only), "Review comments from #7");
        assert_eq!(own_words(&only), "");

        let own = format!(
            "1 review comment {from}, and my 2 comments on the branch's changes, which come \
             first:\n\nsrc/a.rs:4-5\n````diff\n+```\n+\n````\nName `it`:\nplease.\n\nb.rs:1\nTwo?"
        );
        let both = format!("{own}\n\nThe review comments from #7 follow. {THEIRS}");
        assert_eq!(title(&both), "please.");
        assert_eq!(own_words(&both), own);
        let (_, comments) = own.split_once('\n').unwrap();
        assert_eq!(
            own_message(&both),
            format!("Review comments on the branch's changes:\n{comments}")
        );
        assert_eq!(own_message(&only), "");
        let quotes = both.replace("Two?", "The review comments from #6 follow. Three?");
        assert!(own_words(&quotes).ends_with("Three?"));
        // One that says nothing.
        let none = both.replace("Name `it`:\nplease.\n", "\n");
        assert_eq!(title(&none), "Review comments from #7");
    }

    #[test]
    fn the_users_words_are_told_from_others() {
        let theirs = "Address this review comment from #7 (https://github.com/o/r/pull/7). It is \
                      quoted.\n\n1. a.rs:4\n```diff\n+x\n```\nmaria:\n> Any news?\n";
        assert_eq!(title(theirs), "Review comment from #7");
        assert_eq!(own_words(theirs), "");
        assert_eq!(summary(theirs).unwrap(), "1 review comment from #7");

        let comments = "on your changes:\n\na.rs:7\nKeep this\n\n1. b.rs:1\n```diff\n+y\n```\nTwo";
        let both = format!("My 2 comments {comments}\n\n{theirs}");
        assert_eq!(title(&both), "Keep this");
        assert_eq!(own_message(&both), format!("Review comments {comments}"));
        assert_eq!(summary(&both).unwrap(), "1 review comment and 2 of yours");

        // The user's own message, which only starts like one.
        let typed = "My comment on the plan:\n\na.rs:7\nKeep this";
        assert_eq!(own_message(typed), typed);
    }

    #[test]
    fn an_edited_message_is_not_titled_by_others() {
        let from = "from #7 (https://github.com/o/r/pull/7)";
        let only = format!("Review comments {from}. {THEIRS}");
        let before = format!("Please look at this\n\n{only}");
        assert_eq!(title(&before), "Please look at this");
        assert_eq!(own_words(&before), "Please look at this");
        let asks = only.replace("Fix what is right", "Only the first");
        assert_eq!(title(&asks), "Review comments from #7");
        assert_eq!(own_words(&asks), "");
        let own = "Review comments on your changes:\n\na.rs:7\n```diff\n-old\n```\nKeep this";
        let two = format!("{own}\n\n{only}");
        assert_eq!(title(&two), "Keep this");
        assert_eq!(own_words(&two), own);
    }
}
