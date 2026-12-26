//! What a failed transfer tells the user: a plain sentence first, then what
//! the program said, for whoever has to look into it.

use crate::fmt;

/// Where each of a transfer's two machines stands in a failure.
pub(crate) struct Machines<'a> {
    /// The machine that said it, whose disk or folder it is about.
    pub on: &'a str,
    /// The server the transfer goes to or comes from.
    pub server: &'a str,
}

/// `said`, a failure's own words, under a sentence that says what happened.
/// Words that are plain already stay as they are.
pub(crate) fn explain(said: &str, machines: &Machines<'_>) -> String {
    let lower = said.to_lowercase();
    if PLAIN.iter().any(|start| lower.starts_with(start)) {
        return said.to_owned();
    }
    recognised(said, machines).unwrap_or_else(|| format!("The copy didn't work.\n{said}"))
}

/// Like [`explain`], but `None` for a failure it has no sentence for.
pub(crate) fn recognised(said: &str, machines: &Machines<'_>) -> Option<String> {
    let lower = said.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    let Machines { on, server } = machines;
    let sentence = if has(&["insufficient disk space", "insufficientspace"]) {
        match (number_after(&lower, "need "), number_after(&lower, "free ")) {
            (Some(need), Some(free)) => format!(
                "There isn't enough space on {on}: this needs {}, and {} is free.",
                fmt::bytes(need),
                fmt::bytes(free)
            ),
            _ => format!("There isn't enough space on {on}."),
        }
    } else if has(&["no space left", "disk is full", "disk quota"]) {
        format!("The disk of {on} is full.")
    } else if has(&["exceeds cap", "exceeds limit"]) {
        format!(
            "This is too much to copy: at most {} can go at once.",
            fmt::bytes(chasm_protocol::MAX_TRANSFER_BUNDLE_BYTES)
        )
    } else if has(&[
        "bridge closed",
        "connection",
        "disconnected",
        "broken pipe",
        "timed out",
        "unreachable",
        "could not resolve",
    ]) {
        format!("The connection to {server} was lost.")
    } else {
        return None;
    };
    // One word that the sentence has said already.
    if lower == "disconnected" {
        return Some(sentence);
    }
    Some(format!("{sentence}\n{said}"))
}

/// How the failures begin that say plainly what is wrong with a repository.
const PLAIN: &[&str] = &[
    "branch ",
    "unresolved merge conflicts",
    "nested git repositories",
    "unsupported submodules",
    "sparse checkouts",
    "missing git lfs content",
];

/// The number that follows `word` in `text`.
fn number_after(text: &str, word: &str) -> Option<u64> {
    let (_, rest) = text.split_once(word)?;
    let digits = rest.find(|c: char| !c.is_ascii_digit());
    rest[..digits.unwrap_or(rest.len())].parse().ok()
}

/// The sentence of an [`explain`]ed failure, and the program's words.
pub(crate) fn parts(error: &str) -> (&str, Option<&str>) {
    match error.split_once('\n') {
        Some((sentence, said)) => (sentence, Some(said.trim())),
        None => (error, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(said: &str) -> String {
        let machines = Machines {
            on: "this Mac",
            server: "build",
        };
        let error = explain(said, &machines);
        let (sentence, below) = parts(&error);
        assert!(below.is_none_or(|b| b == said), "{below:?}");
        sentence.to_owned()
    }

    #[test]
    fn a_failure_starts_with_a_plain_sentence() {
        assert_eq!(
            told(
                "insufficient disk space for transfer tr-1 (need 150047330 bytes, free 62914560 bytes)"
            ),
            "There isn't enough space on this Mac: this needs 143 MB, and 60 MB is free."
        );
        assert_eq!(
            told("write_error: No space left on device (os error 28)"),
            "The disk of this Mac is full."
        );
        assert_eq!(
            told("bridge closed before completion receipt"),
            "The connection to build was lost."
        );
        assert_eq!(told("disconnected"), "The connection to build was lost.");
        assert_eq!(told("invalid bundle: bad header"), "The copy didn't work.");
        assert_eq!(
            told("branch fix already exists"),
            "branch fix already exists"
        );
    }
}
