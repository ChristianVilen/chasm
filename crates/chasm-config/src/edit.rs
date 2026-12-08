//! Writing a setting into the config file's text as a person would: the
//! one line changed, or the missing keys added at the end of their
//! section, every other line, comment and blank kept as it was.
//!
//! Only block mappings are edited. A setting the file spells another way,
//! in a flow mapping (`agents: {…}`) or a block scalar, is refused rather
//! than rewritten; so is an edit that doesn't then read back as the file
//! did with only that value changed, as when the running channel's entry
//! overrides it or the file holds YAML the line editor misreads.

use std::path::Path;

use chasm_model::{AgentMode, Harness};

/// `text` with `agents.default_mode.<harness>` set to `mode`, read back
/// for `channel` to check that it took and that nothing else changed.
pub fn with_default_mode(
    text: &str,
    channel: &str,
    home: &Path,
    harness: Harness,
    mode: AgentMode,
) -> Result<String, String> {
    let path = ["agents", "default_mode", harness.as_str()];
    let label = path.join(".");
    let before = crate::parse(text, channel, home);
    if before.source(&label) == crate::Source::Channel {
        return Err(format!(
            "{label} is set elsewhere in the file, under channels.{channel}"
        ));
    }
    let Some(mut expected) = before.config else {
        return Err(format!("{label} can't be written: the file doesn't read"));
    };
    expected.agents.default_mode.insert(harness, mode);
    let edited = set_scalar(text, &path, mode.as_str())?;
    let after = crate::parse(&edited, channel, home);
    match after.config {
        Some(c) if c == expected && after.diagnostics.len() <= before.diagnostics.len() => {
            Ok(edited)
        }
        _ => Err(format!("{label} is written in a form chasm doesn't edit")),
    }
}

/// `text` with the scalar at the dotted `path` set to `value`, a plain
/// YAML scalar.
pub(crate) fn set_scalar(text: &str, path: &[&str], value: &str) -> Result<String, String> {
    let mut lines: Vec<String> = text.split_inclusive('\n').map(str::to_owned).collect();
    if lines.last().is_some_and(|l| !l.ends_with('\n')) {
        lines.last_mut().unwrap().push('\n');
    }
    let (mut lo, mut hi, mut parent) = (0, lines.len(), None::<usize>);
    for (depth, key) in path.iter().enumerate() {
        let indent = content(&lines[lo..hi])
            .next()
            .map(|(_, line)| indent_of(line));
        let found = indent.and_then(|indent| {
            (lo..hi).find(|&i| indent_of(&lines[i]) == indent && key_of(&lines[i]) == Some(key))
        });
        let Some(at) = found else {
            let indent = indent.unwrap_or_else(|| parent.map_or(0, |p| p + 2));
            let at = content(&lines[lo..hi])
                .last()
                .map_or(lo, |(i, _)| lo + i + 1);
            let added = path[depth..].iter().enumerate().map(|(n, k)| {
                let pad = " ".repeat(indent + 2 * n);
                match n + depth + 1 == path.len() {
                    true => format!("{pad}{k}: {value}\n"),
                    false => format!("{pad}{k}:\n"),
                }
            });
            lines.splice(at..at, added);
            return Ok(lines.concat());
        };
        let line = &lines[at];
        let rest = after_key(line);
        let (inline, comment) = split_comment(rest);
        let label = path[..=depth].join(".");
        if depth + 1 == path.len() {
            if inline.starts_with(['{', '[', '|', '>', '&', '*', '!', '"', '\'']) {
                return Err(format!("{label} is written in a form chasm doesn't edit"));
            }
            let head = key_head(line);
            lines[at] = match comment {
                Some(comment) => format!("{head} {value} {comment}\n"),
                None => format!("{head} {value}\n"),
            };
            return Ok(lines.concat());
        }
        if !matches!(inline, "" | "~" | "null" | "Null" | "NULL") {
            return Err(format!("{label} is written in a form chasm doesn't edit"));
        }
        if !inline.is_empty() {
            // `key: ~` or `key: null` is an empty section.
            lines[at] = match comment {
                Some(comment) => format!("{} {comment}\n", key_head(line)),
                None => format!("{}\n", key_head(line)),
            };
        }
        let own = indent_of(&lines[at]);
        let end = ((at + 1)..hi)
            .find(|&i| {
                let l = &lines[i];
                !is_blank_or_comment(l) && indent_of(l) <= own
            })
            .unwrap_or(hi);
        (lo, hi, parent) = (at + 1, end, Some(own));
    }
    unreachable!("a path has keys")
}

/// The lines of `lines` holding a key or value, with their indexes.
fn content(lines: &[String]) -> impl DoubleEndedIterator<Item = (usize, &String)> {
    lines
        .iter()
        .enumerate()
        .filter(|(_, l)| !is_blank_or_comment(l))
}

/// A line with no key or value: blank, a comment, or a document marker.
fn is_blank_or_comment(line: &str) -> bool {
    let t = line.trim_start();
    let marker = ["---", "..."].contains(&line.trim_end());
    t.is_empty() || t.starts_with('#') || marker
}

fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

/// The plain key `line` maps, if it is `key:` followed by nothing, a space
/// or a comment.
fn key_of(line: &str) -> Option<&str> {
    let t = line.trim_start_matches(' ');
    let (key, rest) = t.split_once(':')?;
    let ok = !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
        && (rest.is_empty() || rest.starts_with([' ', '\n', '\r', '\t']));
    ok.then_some(key)
}

/// `line` through its key's colon.
fn key_head(line: &str) -> &str {
    line.find(':').map_or(line, |i| &line[..=i])
}

/// What follows `line`'s key and colon, its line ending dropped.
fn after_key(line: &str) -> &str {
    let t = line.trim_end_matches(['\n', '\r']);
    t.split_once(':').map_or("", |(_, rest)| rest)
}

/// `rest`'s value, trimmed, and the comment after it, if any.
fn split_comment(rest: &str) -> (&str, Option<&str>) {
    let at = rest
        .match_indices('#')
        .find(|(i, _)| *i == 0 || rest[..*i].ends_with([' ', '\t']))
        .map(|(i, _)| i);
    match at {
        Some(i) => (rest[..i].trim(), Some(&rest[i..])),
        None => (rest.trim(), None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(text: &str) -> Result<String, String> {
        set_scalar(
            text,
            &["agents", "default_mode", "claude"],
            "bypassPermissions",
        )
    }

    #[test]
    fn a_value_is_changed_on_its_line_keeping_its_comment() {
        let text = "# mine\nagents:\n  default_mode:\n    claude: plan  # why\n    agy: plan\n";
        assert_eq!(
            set(text).unwrap(),
            "# mine\nagents:\n  default_mode:\n    claude: bypassPermissions # why\n    agy: plan\n"
        );
    }

    #[test]
    fn missing_keys_go_at_the_end_of_their_section() {
        // Indented as the section already is, before what follows it.
        let text = "agents:\n    idle_stop: 1h\n\n    # done\nui:\n  text_size: 14\n";
        assert_eq!(
            set(text).unwrap(),
            "agents:\n    idle_stop: 1h\n    default_mode:\n      claude: bypassPermissions\n\n    # done\nui:\n  text_size: 14\n"
        );
        // No section: at the end, after a last line without its newline.
        assert_eq!(
            set("# only a comment\nui:\n  text_size: 14").unwrap(),
            "# only a comment\nui:\n  text_size: 14\nagents:\n  default_mode:\n    claude: bypassPermissions\n"
        );
        assert_eq!(
            set("").unwrap(),
            "agents:\n  default_mode:\n    claude: bypassPermissions\n"
        );
        // An empty section is filled.
        assert_eq!(
            set("agents:\n  default_mode: ~\n").unwrap(),
            "agents:\n  default_mode:\n    claude: bypassPermissions\n"
        );
    }

    #[test]
    fn document_markers_and_commented_nulls_are_kept() {
        assert_eq!(
            set("---\nui:\n  text_size: 14\n...\n").unwrap(),
            "---\nui:\n  text_size: 14\nagents:\n  default_mode:\n    claude: bypassPermissions\n...\n"
        );
        assert_eq!(
            set("agents:\n  default_mode: Null  # none yet\n").unwrap(),
            "agents:\n  default_mode: # none yet\n    claude: bypassPermissions\n"
        );
    }

    #[test]
    fn forms_it_cant_edit_are_refused() {
        assert!(set("agents: {default_mode: {claude: plan}}\n").is_err());
        assert!(set("agents:\n  default_mode:\n    claude: \"plan\"\n").is_err());
    }

    #[test]
    fn the_edit_must_read_back_as_the_mode() {
        let home = Path::new("/home/u");
        let ok = with_default_mode(
            "agents:\n  idle_stop: 1h\n",
            "stable",
            home,
            Harness::Claude,
            AgentMode::Bypass,
        );
        assert_eq!(
            ok.unwrap(),
            "agents:\n  idle_stop: 1h\n  default_mode:\n    claude: bypassPermissions\n"
        );
        // The running channel's entry wins over the top level.
        let overridden =
            "channels:\n  stable:\n    agents:\n      default_mode:\n        claude: plan\n";
        let err = with_default_mode(
            overridden,
            "stable",
            home,
            Harness::Claude,
            AgentMode::Bypass,
        );
        assert_eq!(
            err.unwrap_err(),
            "agents.default_mode.claude is set elsewhere in the file, under channels.stable"
        );
        // An edit that would change another setting, here a block scalar
        // whose last line looks like a comment, is refused.
        let block = "editor: |-\n  zed\n  # literal\n";
        let refused = with_default_mode(block, "stable", home, Harness::Claude, AgentMode::Bypass);
        assert_eq!(
            refused.unwrap_err(),
            "agents.default_mode.claude is written in a form chasm doesn't edit"
        );
    }
}
