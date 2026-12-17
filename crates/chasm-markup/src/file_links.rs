//! Files a message cites by path, such as `src/foo.rs:42`, and where in
//! its worktree each one is.
//!
//! A citation is a path, absolute or relative, with an optional line:
//! `:42`, `:42:7`, `:42-50` or `#L42` (`#L42C7`, `#L42-L50`). Plain text
//! is split into words, each stripped of the punctuation prose puts
//! around it, and a word cites a file only if it has a directory, an
//! extension or a line, so ordinary words never do. Inline code and link
//! targets may also name a bare file, such as `justfile`. URLs and other schemes
//! never cite a file, except `file://` ones. Whether the file exists is
//! up to the caller: [`resolve`] asks it of each path it tries.

use std::ops::Range;

/// A file a message cites, as it wrote it, and the line it points at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cite {
    /// The path without its line, `/`-separated.
    pub path: String,
    /// The line, counted from 1.
    pub line: Option<u32>,
}

/// Schemes whose body can be all digits, as `tel:5550100`, which would
/// otherwise read as a file and a line.
const OPAQUE_SCHEMES: [&str; 8] = [
    "tel",
    "sms",
    "mailto",
    "callto",
    "facetime",
    "facetime-audio",
    "geo",
    "urn",
];

/// Drive paths may have a leading slash in a file URL. Exclude network
/// shares, device prefixes, drive-relative paths and alternate streams.
#[cfg(windows)]
pub fn local_drive_path(path: &str) -> Option<&str> {
    use std::path::Path;
    let path = path.strip_prefix('/').unwrap_or(path);
    match Path::new(path).components().next()? {
        std::path::Component::Prefix(prefix)
            if matches!(prefix.kind(), std::path::Prefix::Disk(_))
                && Path::new(path).is_absolute()
                && !path[2..].contains(':')
                && !path.contains(char::is_control) =>
        {
            Some(path)
        }
        _ => None,
    }
}

/// The byte ranges of the words of plain `text` that may cite a file,
/// each without the punctuation around it.
pub fn candidates(text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut at = 0;
    for word in text.split_inclusive(char::is_whitespace) {
        let start = at;
        at += word.len();
        let word = word.trim_end();
        let lead = word.len()
            - word
                .trim_start_matches(['(', '[', '{', '<', '"', '\''])
                .len();
        let body = word[lead..]
            .trim_end_matches([')', ']', '}', '>', '"', '\'', ',', ';', '.', '!', '?', ':']);
        if parse(body, true).is_some() {
            out.push(start + lead..start + lead + body.len());
        }
    }
    out
}

/// `token` read as a citation: a word of plain text when `plain`, else
/// inline code or a link's target, which may name a bare file.
pub fn parse(token: &str, plain: bool) -> Option<Cite> {
    if token.is_empty() || token.contains(char::is_whitespace) {
        return None;
    }
    let (path, line) = match token.strip_prefix("file://") {
        Some(rest) => {
            let rest = rest.strip_prefix("localhost").unwrap_or(rest);
            if !rest.starts_with('/') {
                return None;
            }
            let (path, line) = split_fragment(rest)?;
            (percent_decode(path)?, line)
        }
        #[cfg(windows)]
        None if matches!(
            token.as_bytes(),
            [b'a'..=b'z' | b'A'..=b'Z', b':', b'/' | b'\\', ..]
        ) =>
        {
            let rest = &token[2..];
            let (path, line) = if rest.contains('#') {
                split_fragment(rest)?
            } else {
                split_colon_line(rest)?
            };
            (token[..2 + path.len()].to_owned(), line)
        }
        None => {
            if token.contains("://") || has_scheme(token) {
                return None;
            }
            let (path, line) = match token.find('#') {
                Some(_) => split_fragment(token)?,
                None => split_colon_line(token)?,
            };
            (path.to_owned(), line)
        }
    };
    #[cfg(windows)]
    if let Some(drive) = local_drive_path(&path) {
        let path = drive.replace('\\', "/");
        if path.ends_with('/') || (plain && line.is_none() && !looks_like_file(&path)) {
            return None;
        }
        return Some(Cite { path, line });
    }
    if path.is_empty() || path.ends_with('/') || path.starts_with('~') || path.contains(':') {
        return None;
    }
    if plain && line.is_none() && !looks_like_file(&path) {
        return None;
    }
    Some(Cite { path, line })
}

/// Where the file at `path` is in the worktree at `root`, relative to it
/// and `/`-separated, if `exists` says it is there. A relative path is
/// tried from `inside`, the directory under `root` the message was
/// written in, then from `root`. Paths that lead out of `root` resolve to
/// nothing.
pub fn resolve(
    path: &str,
    root: &str,
    inside: &str,
    exists: impl Fn(&str) -> bool,
) -> Option<String> {
    #[cfg(windows)]
    if let Some(drive) = local_drive_path(path) {
        let rel = std::path::Path::new(drive).strip_prefix(root).ok()?;
        return normalize(&rel.to_str()?.replace('\\', "/")).filter(|rel| exists(rel));
    }
    let root = root.trim_end_matches('/');
    if path.starts_with('/') {
        let rel = path.strip_prefix(root)?.strip_prefix('/')?;
        return normalize(rel).filter(|rel| exists(rel));
    }
    let inside = inside.trim_matches('/');
    let from_inside = (!inside.is_empty()).then(|| format!("{inside}/{path}"));
    [from_inside.as_deref(), Some(path)]
        .into_iter()
        .flatten()
        .filter_map(normalize)
        .find(|rel| exists(rel))
}

/// `path` without `.` and `..`, if it stays under the directory it is
/// relative to.
fn normalize(path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// A scheme other than a file's: `mailto:`, `javascript:` or `tel:5550`,
/// but not `foo.rs:42`, whose colon starts a line.
fn has_scheme(token: &str) -> bool {
    let Some(colon) = token.find(':') else {
        return false;
    };
    let scheme = &token[..colon];
    let is_scheme = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'));
    if !is_scheme {
        return false;
    }
    let digit_next = token[colon + 1..].starts_with(|c: char| c.is_ascii_digit());
    !digit_next || OPAQUE_SCHEMES.contains(&scheme.to_ascii_lowercase().as_str())
}

/// `token` split at its `#` into a path and the line of a `L42`, `L42C7`
/// or `L42-L50` fragment; none for any other fragment.
fn split_fragment(token: &str) -> Option<(&str, Option<u32>)> {
    let Some((path, fragment)) = token.split_once('#') else {
        return Some((token, None));
    };
    if fragment.is_empty() {
        return Some((path, None));
    }
    let (start, end) = match fragment.split_once('-') {
        Some((start, end)) => (start, Some(end)),
        None => (fragment, None),
    };
    let line_of = |part: &str, l_optional: bool| -> Option<u32> {
        let part = match part.strip_prefix(['L', 'l']) {
            Some(rest) => rest,
            None if l_optional => part,
            None => return None,
        };
        let line = match part.split_once(['C', 'c']) {
            Some((line, column)) => {
                number(column)?;
                line
            }
            None => part,
        };
        number(line)
    };
    let line = line_of(start, false)?;
    if let Some(end) = end
        && line_of(end, true)? < line
    {
        return None;
    }
    Some((path, Some(line)))
}

/// `token` split into a path and the line of a `:42`, `:42:7` or
/// `:42-50` suffix.
fn split_colon_line(token: &str) -> Option<(&str, Option<u32>)> {
    let Some(colon) = token.find(':') else {
        return Some((token, None));
    };
    let (path, suffix) = (&token[..colon], &token[colon + 1..]);
    let (start, end) = match suffix.split_once('-') {
        Some((start, end)) => (start, Some(end)),
        None => (suffix, None),
    };
    let line_of = |part: &str| -> Option<u32> {
        match part.split_once(':') {
            Some((line, column)) => {
                number(column)?;
                number(line)
            }
            None => number(part),
        }
    };
    let line = line_of(start)?;
    if let Some(end) = end
        && line_of(end)? < line
    {
        return None;
    }
    Some((path, Some(line)))
}

/// A whole number from 1, in ASCII digits only.
fn number(text: &str) -> Option<u32> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok().filter(|n| *n > 0)
}

/// A path prose names as a file: with a directory, a dotfile, or a name
/// with an extension.
fn looks_like_file(path: &str) -> bool {
    if path.contains('/') {
        return !path.trim_start_matches('/').split('/').any(str::is_empty);
    }
    if let Some(rest) = path.strip_prefix('.') {
        return !rest.is_empty() && !rest.starts_with('.');
    }
    path.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty()
            && ext.starts_with(|c: char| c.is_ascii_alphabetic())
            && ext.chars().all(|c| c.is_ascii_alphanumeric())
    })
}

/// A relative link destination suitable for joining directly to a workspace
/// directory. Decode before checking for schemes, roots and parent components.
pub fn relative_link_path(target: &str) -> Option<String> {
    let path = percent_decode(target)?;
    if path.is_empty()
        || path.starts_with(['/', '~'])
        || path.ends_with('/')
        || path.contains([':', '\\', '?', '#'])
        || path.contains(char::is_control)
        || path.split('/').any(|part| part == "..")
    {
        return None;
    }
    Some(path)
}

/// `text` with its `%XX` escapes decoded, if they are valid UTF-8.
pub fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = text.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn drive_citations_keep_line_numbers() {
        for token in ["C:/repo/src/main.rs:42", r"C:\repo\src\main.rs#L42"] {
            assert_eq!(parse(token, true), cite("C:/repo/src/main.rs", Some(42)));
        }
    }

    #[cfg(windows)]
    #[test]
    fn drive_citations_resolve_in_their_worktree() {
        let file = parse("file:///C:/repo/src/main.rs#L42", true).unwrap();
        let found = |root| resolve(&file.path, root, "", |p| p == "src/main.rs");
        assert_eq!(found(r"C:\repo").as_deref(), Some("src/main.rs"));
        assert_eq!(found(r"D:\repo"), None);
    }

    fn cite(path: &str, line: Option<u32>) -> Option<Cite> {
        Some(Cite {
            path: path.into(),
            line,
        })
    }

    #[test]
    fn reads_lines_in_every_form() {
        assert_eq!(parse("src/foo.rs", true), cite("src/foo.rs", None));
        assert_eq!(parse("src/foo.rs:42", true), cite("src/foo.rs", Some(42)));
        assert_eq!(parse("src/foo.rs:42:7", true), cite("src/foo.rs", Some(42)));
        assert_eq!(
            parse("src/foo.rs:42-50", true),
            cite("src/foo.rs", Some(42))
        );
        assert_eq!(parse("src/foo.rs#L42", true), cite("src/foo.rs", Some(42)));
        assert_eq!(
            parse("src/foo.rs#L42C7", true),
            cite("src/foo.rs", Some(42))
        );
        assert_eq!(
            parse("src/foo.rs#L42-L50", true),
            cite("src/foo.rs", Some(42))
        );
        assert_eq!(parse("/w/a b.rs", false), None);
        assert_eq!(
            parse("file:///w/a%20b.rs#L3", false),
            cite("/w/a b.rs", Some(3))
        );
    }

    #[test]
    fn rejects_bad_lines() {
        for token in [
            "src/foo.rs:0",
            "src/foo.rs:x",
            "src/foo.rs:9-3",
            "src/foo.rs:",
            "src/foo.rs#section",
            "src/foo.rs#L0",
            "src/foo.rs:99999999999",
            "src/foo.rs:42:",
        ] {
            assert_eq!(parse(token, false), None, "{token}");
        }
    }

    #[test]
    fn urls_and_schemes_cite_nothing() {
        for token in [
            "https://example.com/src/foo.rs",
            "mailto:a@example.com",
            "javascript:alert(1)",
            "tel:5550100",
            "urn:123",
            "http://x.y/z.rs:42",
            "std::fs::read",
            "file://host/etc/hosts",
        ] {
            assert_eq!(parse(token, false), None, "{token}");
        }
    }

    #[test]
    fn prose_cites_only_what_looks_like_a_file() {
        for token in ["justfile", "3", "v1.2", "foo.", "..", "a//b"] {
            assert_eq!(parse(token, true), None, "{token}");
        }
        assert_eq!(parse("justfile", false), cite("justfile", None));
        assert_eq!(parse("Makefile:42", true), cite("Makefile", Some(42)));
        assert_eq!(parse("Cargo.toml", true), cite("Cargo.toml", None));
        assert_eq!(parse(".gitignore", true), cite(".gitignore", None));
        assert_eq!(parse("~/x.rs", false), None);
        assert_eq!(parse("/w/x.rs", true), cite("/w/x.rs", None));
        assert_eq!(parse("src/", false), None);
    }

    #[test]
    fn finds_words_without_their_punctuation() {
        let text = "See (src/a.rs:4), `x` and \"b/c.md\". Also https://e.com/d.rs, \
                    e.g. 3.5 and lib.rs:";
        let found: Vec<&str> = candidates(text).into_iter().map(|r| &text[r]).collect();
        // Words shaped like files are only candidates: "e.g" exists nowhere.
        assert_eq!(found, ["src/a.rs:4", "b/c.md", "e.g", "lib.rs"]);
    }

    #[test]
    fn resolves_inside_the_worktree_only() {
        let files = ["src/a.rs", "crates/x/src/lib.rs", "README.md"];
        let exists = |p: &str| files.contains(&p);
        let resolve = |path: &str, inside: &str| resolve(path, "/w/repo", inside, exists);
        assert_eq!(resolve("src/a.rs", ""), Some("src/a.rs".into()));
        assert_eq!(resolve("./src/../src/a.rs", ""), Some("src/a.rs".into()));
        assert_eq!(resolve("/w/repo/src/a.rs", ""), Some("src/a.rs".into()));
        assert_eq!(
            resolve("src/lib.rs", "crates/x"),
            Some("crates/x/src/lib.rs".into())
        );
        assert_eq!(resolve("README.md", "crates/x"), Some("README.md".into()));
        assert_eq!(
            resolve("../../README.md", "crates/x"),
            Some("README.md".into())
        );
        assert_eq!(resolve("src/missing.rs", ""), None);
        assert_eq!(resolve("src", ""), None);
        assert_eq!(resolve("../repo/src/a.rs", ""), None);
        assert_eq!(resolve("/w/repo-other/src/a.rs", ""), None);
        assert_eq!(resolve("/etc/hosts", ""), None);
        assert_eq!(resolve("/w/repo", ""), None);
    }
}
