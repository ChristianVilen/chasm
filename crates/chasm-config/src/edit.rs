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

use crate::yaml::{self, Kind, Node};
use crate::{Parsed, Source};

/// `text` with the setting `key`, a fixed key's dotted path, set to
/// `value`, or taken out of the file with `None`, which leaves it to its
/// default. The edit is read back for `channel` to check that it took and
/// that nothing else changed.
pub fn with_setting(
    text: &str,
    channel: &str,
    home: &Path,
    key: &str,
    value: Option<&str>,
) -> Result<String, String> {
    let Some(spec) = crate::KEYS.iter().find(|k| k.path == key) else {
        return Err(format!("{key} isn't a setting chasm writes"));
    };
    let path: Vec<&str> = key.split('.').collect();
    let before = crate::parse(text, channel, home);
    if before.source(key) == Source::Channel {
        return Err(format!(
            "{key} is set elsewhere in the file, under channels.{channel}"
        ));
    }
    let problems = before.diagnostics.len();
    let Some(config) = before.config else {
        return Err(format!("{key} can't be written: the file doesn't read"));
    };
    let refused = || format!("{key} is written in a form chasm doesn't edit");
    let reads_back = |edited: &str| -> Result<Parsed, String> {
        let after = crate::parse(edited, channel, home);
        match after.config.is_some() && after.diagnostics.len() <= problems {
            true => Ok(after),
            false => Err(refused()),
        }
    };
    match value {
        Some(value) => {
            let node =
                plain(value).ok_or_else(|| format!("{key} can't be written as {value:?}"))?;
            let mut expected = config;
            (spec.set)(&mut expected, &node, home).map_err(|e| format!("{key}: {e}"))?;
            let edited = set_scalar(text, &path, value)?;
            let after = reads_back(&edited)?;
            match after.config == Some(expected) {
                true => Ok(edited),
                false => Err(refused()),
            }
        }
        None => {
            let (edited, old) = unset_scalar(text, &path)?;
            let Some(old) = old else {
                return Ok(edited);
            };
            let after = reads_back(&edited)?;
            if after.source(key) == Source::File {
                return Err(refused());
            }
            // With the value taken out put back, it is the file as it was.
            let mut restored = after.config.unwrap_or_default();
            if let Some(node) = plain(&old) {
                let _ = (spec.set)(&mut restored, &node, home);
            }
            match restored == config {
                true => Ok(edited),
                false => Err(refused()),
            }
        }
    }
}

/// `value` as the node a file's `key: value` gives, if it is a plain
/// scalar that reads back as itself.
fn plain(value: &str) -> Option<Node> {
    if value.is_empty() || value.contains(['\n', '\r']) {
        return None;
    }
    let (root, _) = yaml::parse(&format!("k: {value}\n")).ok()?;
    let Kind::Map(mut entries) = root?.kind else {
        return None;
    };
    let node = match entries.len() {
        1 => entries.pop()?.value,
        _ => return None,
    };
    let reads = matches!(&node.kind, Kind::Scalar { text, plain: true } if text == value);
    (reads && !node.is_null()).then_some(node)
}

fn split(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = text.split_inclusive('\n').map(str::to_owned).collect();
    if lines.last().is_some_and(|l| !l.ends_with('\n')) {
        lines.last_mut().unwrap().push('\n');
    }
    lines
}

/// Where the section the key on line `at` opens ends, before `hi`: the
/// next line holding a key or value indented no deeper than it.
fn section_end(lines: &[String], at: usize, hi: usize) -> usize {
    let own = indent_of(&lines[at]);
    ((at + 1)..hi)
        .find(|&i| !is_blank_or_comment(&lines[i]) && indent_of(&lines[i]) <= own)
        .unwrap_or(hi)
}

/// The line among `lines[lo..hi]` that maps `key` at the section's own
/// indent, and that indent, `None` for a section with no lines.
fn find_key(lines: &[String], lo: usize, hi: usize, key: &str) -> (Option<usize>, Option<usize>) {
    let indent = content(&lines[lo..hi])
        .next()
        .map(|(_, line)| indent_of(line));
    let at = indent.and_then(|indent| {
        (lo..hi).find(|&i| indent_of(&lines[i]) == indent && key_of(&lines[i]) == Some(key))
    });
    (at, indent)
}

/// What a value that isn't a plain scalar on the key's line starts with.
const FORMS: [char; 9] = ['{', '[', '|', '>', '&', '*', '!', '"', '\''];

/// `text` with the scalar at the dotted `path` set to `value`, a plain
/// YAML scalar.
pub(crate) fn set_scalar(text: &str, path: &[&str], value: &str) -> Result<String, String> {
    let mut lines = split(text);
    let (mut lo, mut hi, mut parent) = (0, lines.len(), None::<usize>);
    for (depth, key) in path.iter().enumerate() {
        let (found, indent) = find_key(&lines, lo, hi, key);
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
        let end = section_end(&lines, at, hi);
        if depth + 1 == path.len() {
            // A list or mapping written under the key isn't a scalar.
            let nested = content(&lines[at + 1..end]).next().is_some();
            if nested || inline.starts_with(FORMS) {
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
        (lo, hi, parent) = (at + 1, end, Some(indent_of(&lines[at])));
    }
    unreachable!("a path has keys")
}

/// `text` without the line of the scalar at the dotted `path`, and
/// without the sections that leaves with no key, and the value the line
/// held; `text` as it is and `None` if the file doesn't set it.
pub(crate) fn unset_scalar(text: &str, path: &[&str]) -> Result<(String, Option<String>), String> {
    let mut lines = split(text);
    let (mut lo, mut hi) = (0, lines.len());
    let mut parents = Vec::new();
    for (depth, key) in path.iter().enumerate() {
        let (Some(at), _) = find_key(&lines, lo, hi, key) else {
            return Ok((text.to_owned(), None));
        };
        let (inline, _) = split_comment(after_key(&lines[at]));
        let refused = || {
            let label = path[..=depth].join(".");
            Err(format!("{label} is written in a form chasm doesn't edit"))
        };
        let end = section_end(&lines, at, hi);
        if depth + 1 == path.len() {
            let nested = content(&lines[at + 1..end]).next().is_some();
            if nested || inline.is_empty() || inline.starts_with(FORMS) {
                return refused();
            }
            let old = inline.to_owned();
            lines.remove(at);
            // Innermost first, so a removal moves no line still to check.
            for &parent in parents.iter().rev() {
                let end = section_end(&lines, parent, lines.len());
                if content(&lines[parent + 1..end]).next().is_some() {
                    break;
                }
                lines.remove(parent);
            }
            return Ok((lines.concat(), Some(old)));
        }
        if !inline.is_empty() {
            return refused();
        }
        parents.push(at);
        (lo, hi) = (at + 1, end);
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
    fn a_list_under_the_key_is_refused() {
        let roots = ["project_roots"];
        assert!(set_scalar("project_roots:\n  - ~/code\n", &roots, "x").is_err());
        assert!(unset_scalar("project_roots:\n  - ~/code\n", &roots).is_err());
    }

    #[test]
    fn a_value_is_taken_out_with_the_sections_it_leaves_empty() {
        let unset = |text: &str| unset_scalar(text, &["agents", "default_mode", "claude"]);
        let text =
            "# mine\nagents:\n  default_mode:\n    claude: plan  # why\nui:\n  text_size: 14";
        assert_eq!(
            unset(text).unwrap(),
            (
                "# mine\nui:\n  text_size: 14\n".to_owned(),
                Some("plan".to_owned())
            )
        );
        // A section with another key stays.
        let text = "agents:\n  idle_stop: 1h\n  default_mode:\n    claude: plan\n    agy: plan\n";
        assert_eq!(
            unset(text).unwrap().0,
            "agents:\n  idle_stop: 1h\n  default_mode:\n    agy: plan\n"
        );
        // A key the file doesn't set leaves it as it is.
        assert_eq!(
            unset("ui:\n  text_size: 14").unwrap(),
            ("ui:\n  text_size: 14".to_owned(), None)
        );
        assert!(unset("agents: {default_mode: {claude: plan}}\n").is_err());
        assert!(unset("agents:\n  default_mode:\n    claude: \"plan\"\n").is_err());
    }

    #[test]
    fn a_setting_is_checked_written_and_reset() {
        let home = Path::new("/home/u");
        let with = |text: &str, key: &str, value| with_setting(text, "stable", home, key, value);
        let text = "ui:\n  text_size: 14 # big\n";
        assert_eq!(
            with(text, "ui.text_size", Some("16")).unwrap(),
            "ui:\n  text_size: 16 # big\n"
        );
        assert_eq!(
            with(text, "agents.idle_stop", Some("off")).unwrap(),
            "ui:\n  text_size: 14 # big\nagents:\n  idle_stop: off\n"
        );
        assert_eq!(with(text, "ui.text_size", None).unwrap(), "");
        assert_eq!(with(text, "ui.usage_meters", None).unwrap(), text);
        // A wrong value in the file can be replaced or taken out.
        let wrong = "ui:\n  text_size: huge\n  usage_meters: stacked\n";
        assert_eq!(
            with(wrong, "ui.text_size", Some("12")).unwrap(),
            "ui:\n  text_size: 12\n  usage_meters: stacked\n"
        );
        assert_eq!(
            with(wrong, "ui.text_size", None).unwrap(),
            "ui:\n  usage_meters: stacked\n"
        );
        // A value the key doesn't take, one that isn't a plain scalar and
        // a key that isn't one of the fixed ones are refused.
        assert_eq!(
            with(text, "ui.text_size", Some("99")).unwrap_err(),
            "ui.text_size: expected a text size from 11 to 22, not \"99\""
        );
        assert!(with(text, "titles.model", Some("a # b")).is_err());
        assert!(with(text, "titles.model", Some("[a]")).is_err());
        assert_eq!(
            with(text, "keys.prefix_key", Some("ctrl-a")).unwrap_err(),
            "keys.prefix_key isn't a setting chasm writes"
        );
        // The running channel's entry wins over the top level.
        let overridden =
            "ui:\n  text_size: 14\nchannels:\n  stable:\n    ui:\n      text_size: 12\n";
        assert!(with(overridden, "ui.text_size", None).is_err());
    }

    #[test]
    fn settings_say_where_each_is_set_and_whether_it_can_be_written() {
        let text = "ui: { text_size: 16 }\nagents:\n  idle_stop: \"2h\"\n  auto_continue: false\nscripts:\n  hi:\n    command: echo\nchannels:\n  stable:\n    titles:\n      model: sonnet\n";
        let parsed = crate::parse(text, "stable", Path::new("/home/u"));
        let rows = crate::settings(parsed.config.as_ref().unwrap(), &parsed);
        let row = |key: &str| rows.iter().find(|r| r.key == key).unwrap();
        use crate::{Lock, Source};
        let size = row("ui.text_size");
        assert_eq!(
            (size.value.as_str(), size.source, size.line, size.lock),
            ("16", Source::File, Some(1), Some(Lock::Form))
        );
        assert_eq!(row("ui.usage_meters").lock, Some(Lock::Form));
        assert_eq!(row("agents.idle_stop").lock, Some(Lock::Form));
        let auto = row("agents.auto_continue");
        assert_eq!(
            (auto.value.as_str(), auto.line, auto.lock),
            ("false", Some(4), None)
        );
        let model = row("titles.model");
        assert_eq!(
            (model.source, model.line, model.lock),
            (Source::Channel, Some(11), Some(Lock::Channel))
        );
        let harness = row("agents.default_harness");
        assert!(harness.unset && harness.value == "claude" && harness.lock.is_none());
        assert_eq!(row("scripts.hi.command").line, Some(5));
    }

    #[test]
    fn the_edit_must_read_back_as_the_mode() {
        let home = Path::new("/home/u");
        let with = |text: &str| {
            let key = "agents.default_mode.claude";
            with_setting(text, "stable", home, key, Some("bypassPermissions"))
        };
        let ok = with("agents:\n  idle_stop: 1h\n");
        assert_eq!(
            ok.unwrap(),
            "agents:\n  idle_stop: 1h\n  default_mode:\n    claude: bypassPermissions\n"
        );
        // The running channel's entry wins over the top level.
        let overridden =
            "channels:\n  stable:\n    agents:\n      default_mode:\n        claude: plan\n";
        let err = with(overridden);
        assert_eq!(
            err.unwrap_err(),
            "agents.default_mode.claude is set elsewhere in the file, under channels.stable"
        );
        // An edit that would change another setting, here a block scalar
        // whose last line looks like a comment, is refused.
        let block = "editor: |-\n  zed\n  # literal\n";
        let refused = with(block);
        assert_eq!(
            refused.unwrap_err(),
            "agents.default_mode.claude is written in a form chasm doesn't edit"
        );
    }
}
