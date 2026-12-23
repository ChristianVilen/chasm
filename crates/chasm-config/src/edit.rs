//! Writing a setting into the config file's text as a person would: the
//! one line changed, or the missing keys added at the end of their
//! section, every other line, comment and blank kept as it was.
//!
//! Only block mappings are edited, and the `project_roots` list, written
//! as a block list or a flow list on one line. A setting the file spells
//! another way, in a flow mapping (`agents: {…}`) or a block scalar, is
//! refused rather than rewritten; so is an edit the running channel's
//! entry would override, and one after which the file doesn't read back
//! as the document it was with only that key changed, as when it holds
//! YAML the line editor misreads.

use std::ops::Range;
use std::path::{Path, PathBuf};

use crate::yaml::{self, Entry, Kind, Node};
use crate::{Parsed, Source, ThemeId, Themes, expand_home};

/// `text` with the setting `key`, a fixed key's dotted path, set to
/// `value`, or taken out of the file with `None`, which leaves it to its
/// default. The edit is read back to check that the file then says what
/// it said before with only that key changed. `themes` are the user's own.
pub fn with_setting(
    text: &str,
    channel: &str,
    home: &Path,
    themes: &[ThemeId],
    key: &str,
    value: Option<&str>,
) -> Result<String, String> {
    let value = match value {
        Some(value) => Some(
            (scalar_value(value).or_else(|| flow_list(value)))
                .ok_or_else(|| format!("{key} can't be written as {value:?}"))?,
        ),
        None => None,
    };
    with_value(text, channel, home, themes, key, value)
}

const STATUS_ITEMS_OFF: &str = "status_bar.off";

/// `text` with the status bar item whose program is `file` switched off, or
/// on again: added to `status_bar.off` or taken out of it, the list's other
/// names kept. The key goes with its last name. Checked as [`with_setting`]
/// checks its edit.
pub fn with_status_item(
    text: &str,
    channel: &str,
    home: &Path,
    file: &str,
    on: bool,
) -> Result<String, String> {
    let Some(config) = crate::parse(text, channel, home).config else {
        return Err(format!(
            "{STATUS_ITEMS_OFF} can't be written: the file doesn't read"
        ));
    };
    let mut off = config.status_bar.off;
    if off.iter().any(|name| name == file) != on {
        return Ok(text.to_owned());
    }
    match on {
        true => off.retain(|name| name != file),
        false => off.push(file.to_owned()),
    }
    let value = (!off.is_empty()).then(|| {
        let items = off.iter().map(|name| list_item(name).1).collect();
        let node = Node {
            line: 0,
            kind: Kind::Seq(items),
        };
        (flow(&off), node)
    });
    with_value(text, channel, home, &[], STATUS_ITEMS_OFF, value)
}

/// [`with_setting`] for a value as the file writes it and the node that
/// reads as.
fn with_value(
    text: &str,
    channel: &str,
    home: &Path,
    themes: &[ThemeId],
    key: &str,
    value: Option<(String, Node)>,
) -> Result<String, String> {
    let Some(spec) = crate::KEYS.iter().find(|k| k.path == key) else {
        return Err(format!("{key} isn't a setting chasm writes"));
    };
    let path: Vec<&str> = key.split('.').collect();
    let themes = Themes {
        themes: themes.to_vec(),
        ..Themes::default()
    };
    let before = crate::parse_with_themes(text, channel, home, themes);
    if before.source(key) == Source::Channel {
        return Err(format!(
            "{key} is set elsewhere in the file, under channels.{channel}"
        ));
    }
    let unread = || format!("{key} can't be written: the file doesn't read");
    let Some(config) = before.config else {
        return Err(unread());
    };
    let (root, more) = yaml::parse(text).map_err(|_| unread())?;
    let refused = || format!("{key} is written in a form chasm doesn't edit");
    if more {
        return Err(refused());
    }
    let (edited, expected_node) = match value {
        Some((written, node)) => {
            (spec.set)(&mut config.clone(), &node, home).map_err(|e| format!("{key}: {e}"))?;
            (set_scalar(text, &path, &written)?, Some(node))
        }
        None => match unset_scalar(text, &path)? {
            Some(edited) => (edited, None),
            // A key the parser reads and the line editor can't find.
            None if holds(root.as_ref(), &path) => return Err(refused()),
            None => return Ok(text.to_owned()),
        },
    };
    match reads_as(root.as_ref(), &edited, &path, expected_node) {
        true => Ok(edited),
        false => Err(refused()),
    }
}

/// Whether the line editor can't write the scalar at `path` into `text`,
/// the document `root`: the file spells the key, or something the edit
/// would touch, in a form it doesn't edit.
pub(crate) fn unwritable(text: &str, root: Option<&Node>, path: &[&str]) -> bool {
    const PROBE: &str = "x";
    match set_scalar(text, path, PROBE) {
        Ok(edited) => !reads_as(root, &edited, path, Some(plain_scalar(PROBE))),
        Err(_) => true,
    }
}

/// Whether `edited` is one document that says what `root` did with only
/// the scalar at `path` set to `value`, or taken out.
fn reads_as(root: Option<&Node>, edited: &str, path: &[&str], value: Option<Node>) -> bool {
    let Ok((after, false)) = yaml::parse(edited) else {
        return false;
    };
    let mut expected = root.cloned();
    let changed = match value {
        Some(node) => put(&mut expected, path, node),
        None => take(&mut expected, path),
    };
    changed && said(expected) == said(after)
}

/// What a document says: its tree without lines, and without the keys
/// that have no value or an empty section, which say nothing.
fn said(root: Option<Node>) -> Option<Node> {
    fn strip(mut node: Node) -> Node {
        node.line = 0;
        node.kind = match node.kind {
            Kind::Seq(items) => Kind::Seq(items.into_iter().map(strip).collect()),
            Kind::Map(entries) => Kind::Map(
                entries
                    .into_iter()
                    .map(|e| Entry {
                        key: e.key,
                        line: 0,
                        value: strip(e.value),
                    })
                    .filter(|e| !silent(&e.value))
                    .collect(),
            ),
            scalar => scalar,
        };
        node
    }
    root.map(strip).filter(|root| !silent(root))
}

fn silent(node: &Node) -> bool {
    node.is_null() || matches!(&node.kind, Kind::Map(entries) if entries.is_empty())
}

/// The one entry of `node`'s mapping under `key`, if it is a mapping
/// with exactly one.
fn entry<'a>(node: &'a mut Node, key: &str) -> Result<Option<&'a mut Entry>, ()> {
    let Kind::Map(entries) = &mut node.kind else {
        return Err(());
    };
    let mut found = entries.iter_mut().filter(|e| e.key == key);
    match (found.next(), found.next()) {
        (found, None) => Ok(found),
        _ => Err(()),
    }
}

fn empty_section() -> Node {
    Node {
        line: 0,
        kind: Kind::Map(Vec::new()),
    }
}

fn plain_scalar(text: &str) -> Node {
    Node {
        line: 0,
        kind: Kind::Scalar {
            text: text.to_owned(),
            plain: true,
        },
    }
}

/// Sets the value at `path` in `root`, adding the sections it lacks at
/// the end of theirs; false if a key on the way is there twice or isn't a
/// section.
fn put(root: &mut Option<Node>, path: &[&str], value: Node) -> bool {
    if root.as_ref().is_none_or(Node::is_null) {
        *root = Some(empty_section());
    }
    let mut node = root.as_mut().expect("just filled");
    for (depth, key) in path.iter().enumerate() {
        let last = depth + 1 == path.len();
        if entry(node, key) == Ok(None) {
            let Kind::Map(entries) = &mut node.kind else {
                return false;
            };
            entries.push(Entry {
                key: (*key).to_owned(),
                line: 0,
                value: empty_section(),
            });
        }
        let Ok(Some(found)) = entry(node, key) else {
            return false;
        };
        if last {
            found.value = value;
            return true;
        }
        if found.value.is_null() {
            found.value = empty_section();
        }
        node = &mut found.value;
    }
    false
}

/// Takes the entry at `path` out of `root`; false if the document has no
/// such one entry.
fn take(root: &mut Option<Node>, path: &[&str]) -> bool {
    let Some(mut node) = root.as_mut() else {
        return false;
    };
    let Some((last, sections)) = path.split_last() else {
        return false;
    };
    for key in sections {
        let Ok(Some(found)) = entry(node, key) else {
            return false;
        };
        node = &mut found.value;
    }
    if !matches!(entry(node, last), Ok(Some(_))) {
        return false;
    }
    let Kind::Map(entries) = &mut node.kind else {
        return false;
    };
    entries.retain(|e| e.key != *last);
    true
}

/// Whether the document `root` has a key at `path`.
fn holds(root: Option<&Node>, path: &[&str]) -> bool {
    let mut node = root;
    for key in path {
        let Some(Node {
            kind: Kind::Map(entries),
            ..
        }) = node
        else {
            return false;
        };
        node = entries.iter().find(|e| e.key == *key).map(|e| &e.value);
    }
    node.is_some()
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

/// `value` written as a plain scalar when YAML reads it back as itself, or
/// double-quoted for `#rrggbb` hex colours (which would otherwise start a
/// YAML comment).
fn scalar_value(value: &str) -> Option<(String, Node)> {
    if value.is_empty() || value.contains(['\n', '\r']) {
        return None;
    }
    if let Some(node) = plain(value) {
        return Some((value.to_owned(), node));
    }
    let hex_color = value
        .strip_prefix('#')
        .is_some_and(|hex| hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()));
    if !hex_color {
        return None;
    }
    let written = double_quoted(value);
    let (root, _) = yaml::parse(&format!("k: {written}\n")).ok()?;
    let Kind::Map(mut entries) = root?.kind else {
        return None;
    };
    let node = match entries.len() {
        1 => entries.pop()?.value,
        _ => return None,
    };
    let reads = matches!(&node.kind, Kind::Scalar { text, plain: false } if text == value);
    reads.then_some((written, node))
}

/// `value`, a list of plain scalars such as `[codex, claude]`, written
/// on one line as `[a, b]`, and the node it reads back as.
fn flow_list(value: &str) -> Option<(String, Node)> {
    let inner = value.trim().strip_prefix('[')?.strip_suffix(']')?;
    let items: Vec<&str> = inner.split(',').map(str::trim).collect();
    let plain_item = |item: &&str| plain(item).is_some() && !item.contains(['[', ']', '{', '}']);
    if !items.iter().all(plain_item) {
        return None;
    }
    let written = format!("[{}]", items.join(", "));
    let (root, _) = yaml::parse(&format!("k: {written}\n")).ok()?;
    let Kind::Map(mut entries) = root?.kind else {
        return None;
    };
    let node = match entries.len() {
        1 => entries.pop()?.value,
        _ => return None,
    };
    let reads = matches!(&node.kind, Kind::Seq(read) if read.len() == items.len()
    && read.iter().zip(&items).all(|(n, item)| {
        matches!(&n.kind, Kind::Scalar { text, plain: true } if text == item)
    }));
    reads.then_some((written, node))
}

/// Whether `inline`, what follows a key on its line, is a whole flow
/// list, which the line editor replaces as it does a scalar.
fn one_line_list(inline: &str) -> bool {
    inline.starts_with('[') && inline.ends_with(']')
}

/// The line ending `text` uses.
fn ending(text: &str) -> &'static str {
    match text.contains("\r\n") {
        true => "\r\n",
        false => "\n",
    }
}

fn split(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = text.split_inclusive('\n').map(str::to_owned).collect();
    if lines.last().is_some_and(|l| !l.ends_with('\n')) {
        lines.last_mut().unwrap().push_str(ending(text));
    }
    lines
}

/// Where a new top-level section goes: the end of the file, before a
/// document end marker that closes it.
fn file_end(lines: &[String]) -> usize {
    let closing = lines.iter().rposition(|l| l.trim_end() == "...");
    match closing {
        Some(at) if lines[at + 1..].iter().all(|l| is_blank_or_comment(l)) => at,
        _ => lines.len(),
    }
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
/// YAML scalar or a flow list on one line, replacing a scalar or such a
/// list.
pub(crate) fn set_scalar(text: &str, path: &[&str], value: &str) -> Result<String, String> {
    let mut lines = split(text);
    let nl = ending(text);
    let (mut lo, mut hi, mut parent) = (0, lines.len(), None::<usize>);
    for (depth, key) in path.iter().enumerate() {
        let (found, indent) = find_key(&lines, lo, hi, key);
        let Some(at) = found else {
            let indent = indent.unwrap_or_else(|| parent.map_or(0, |p| p + 2));
            // A section's trailing comments stay at its end; the file's
            // stay with the section they follow.
            let at = match depth {
                0 => file_end(&lines),
                _ => content(&lines[lo..hi])
                    .last()
                    .map_or(lo, |(i, _)| lo + i + 1),
            };
            let added = path[depth..].iter().enumerate().map(|(n, k)| {
                let pad = " ".repeat(indent + 2 * n);
                match n + depth + 1 == path.len() {
                    true => format!("{pad}{k}: {value}{nl}"),
                    false => format!("{pad}{k}:{nl}"),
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
            if nested || (inline.starts_with(FORMS) && !one_line_list(inline)) {
                return Err(format!("{label} is written in a form chasm doesn't edit"));
            }
            // The comment keeps the gap the file gave it.
            let gap = match comment {
                Some(comment) => {
                    let before = &rest[..rest.len() - comment.len()];
                    let gap = &before[before.trim_end().len()..];
                    if inline.is_empty() { " " } else { gap }
                }
                None => "",
            };
            lines[at] = format!(
                "{} {value}{gap}{}{nl}",
                key_head(line),
                comment.unwrap_or_default()
            );
            return Ok(lines.concat());
        }
        if !matches!(inline, "" | "~" | "null" | "Null" | "NULL") {
            return Err(format!("{label} is written in a form chasm doesn't edit"));
        }
        if !inline.is_empty() {
            // `key: ~` or `key: null` is an empty section.
            lines[at] = match comment {
                Some(comment) => format!("{} {comment}{nl}", key_head(line)),
                None => format!("{}{nl}", key_head(line)),
            };
        }
        (lo, hi, parent) = (at + 1, end, Some(indent_of(&lines[at])));
    }
    unreachable!("a path has keys")
}

/// `text` without the line of the scalar at the dotted `path`, and
/// without the sections that leaves with nothing in them; `None` if no
/// line sets it. A section that still holds a comment, or has one on its
/// own line, stays.
pub(crate) fn unset_scalar(text: &str, path: &[&str]) -> Result<Option<String>, String> {
    let mut lines = split(text);
    let (mut lo, mut hi) = (0, lines.len());
    let mut parents = Vec::new();
    for (depth, key) in path.iter().enumerate() {
        let (Some(at), _) = find_key(&lines, lo, hi, key) else {
            return Ok(None);
        };
        let (inline, _) = split_comment(after_key(&lines[at]));
        let refused = || {
            let label = path[..=depth].join(".");
            Err(format!("{label} is written in a form chasm doesn't edit"))
        };
        let end = section_end(&lines, at, hi);
        if depth + 1 == path.len() {
            let nested = content(&lines[at + 1..end]).next().is_some();
            if nested || (inline.starts_with(FORMS) && !one_line_list(inline)) {
                return refused();
            }
            lines.remove(at);
            // Innermost first, so a removal moves no line still to check.
            for &parent in parents.iter().rev() {
                let end = section_end(&lines, parent, lines.len());
                let (_, comment) = split_comment(after_key(&lines[parent]));
                let bare = lines[parent + 1..end].iter().all(|l| l.trim().is_empty());
                if comment.is_some() || !bare {
                    break;
                }
                lines.remove(parent);
            }
            return Ok(Some(lines.concat()));
        }
        if !inline.is_empty() {
            return refused();
        }
        parents.push(at);
        (lo, hi) = (at + 1, end);
    }
    unreachable!("a path has keys")
}

const ROOTS: &str = "project_roots";

fn roots_refused() -> String {
    format!("{ROOTS} is written in a form chasm doesn't edit")
}

/// `text` with the absolute directory `path` added to (`add: true`) or
/// taken out of `project_roots`. A directory under `home` is written as
/// `~/…`, one the list already holds isn't added again, and taking out
/// its last item takes the key out of the file. The edit is read back to
/// check that the file then says what it said before with only that list
/// changed, and that it reads as that list with no new problems.
pub fn with_project_root(
    text: &str,
    channel: &str,
    home: &Path,
    path: &Path,
    add: bool,
) -> Result<String, String> {
    let before = crate::parse(text, channel, home);
    if before.source(ROOTS) == Source::Channel {
        return Err(format!(
            "{ROOTS} is set elsewhere in the file, under channels.{channel}"
        ));
    }
    let unread = || format!("{ROOTS} can't be written: the file doesn't read");
    if before.config.is_none() {
        return Err(unread());
    }
    let (root, more) = yaml::parse(text).map_err(|_| unread())?;
    if more {
        return Err(roots_refused());
    }
    let Some(edited) = edit_roots(text, root.as_ref(), home, path, add)? else {
        return Ok(text.to_owned());
    };
    let after = crate::parse(&edited.text, channel, home);
    let roots = after.config.as_ref().map(|c| &c.project_roots);
    match roots == Some(&edited.roots) && no_new_problems(&before, &after) {
        true => Ok(edited.text),
        false => Err(roots_refused()),
    }
}

/// Whether every problem `after` has, `before` had too, wherever its line.
fn no_new_problems(before: &Parsed, after: &Parsed) -> bool {
    let mut had: Vec<_> = before.diagnostics.iter().collect();
    after.diagnostics.iter().all(|d| {
        let same = |h: &&crate::Diagnostic| {
            (h.severity, &h.key, &h.message) == (d.severity, &d.key, &d.message)
        };
        had.iter().position(same).map(|i| had.remove(i)).is_some()
    })
}

/// Whether the list editor can't add a directory to `project_roots` in
/// `text`, the document `root`: the file spells the list, or the document
/// around it, in a form it doesn't edit.
pub(crate) fn roots_unwritable(text: &str, root: Option<&Node>, home: &Path) -> bool {
    // The first of `/x`, `/x/x`, … the list doesn't hold, so the probe
    // edits.
    let mut probe = PathBuf::from(if cfg!(windows) { r"C:\" } else { "/" });
    loop {
        probe.push("x");
        match edit_roots(text, root, home, &probe, true) {
            Ok(Some(_)) => return false,
            Ok(None) => continue,
            Err(_) => return true,
        }
    }
}

/// An edit of `project_roots` and the directories it then holds, `None`
/// once the key is out of the file.
struct RootsEdit {
    text: String,
    roots: Option<Vec<PathBuf>>,
}

/// How the file writes `project_roots`, and the lines and bytes an edit
/// touches.
enum RootsForm {
    /// No key: a new one goes at the end of the file, indented as the
    /// file's keys are.
    Unset { indent: usize },
    /// The key on line `at` with no value, `~` or `null`.
    Bare { at: usize },
    /// `- item` lines under the key on line `at`, each item on its own
    /// line and all at one indent.
    Block {
        at: usize,
        indent: usize,
        items: Vec<usize>,
    },
    /// `[a, b]` on the key's line `at`: the bytes of its brackets and of
    /// each item in the line.
    Flow {
        at: usize,
        open: usize,
        close: usize,
        items: Vec<Range<usize>>,
    },
}

/// `text`, the document `root`, with `path` added to or taken out of
/// `project_roots`; `None` if the list already says so.
fn edit_roots(
    text: &str,
    root: Option<&Node>,
    home: &Path,
    path: &Path,
    add: bool,
) -> Result<Option<RootsEdit>, String> {
    if !path.is_absolute() {
        return Err(format!(
            "expected an absolute directory, not {:?}",
            path.display().to_string()
        ));
    }
    let entries = match root {
        None => &[][..],
        Some(root) if root.is_null() => &[][..],
        Some(Node {
            kind: Kind::Map(entries),
            ..
        }) => entries,
        Some(_) => return Err(roots_refused()),
    };
    let mut found = entries.iter().filter(|e| e.key == ROOTS);
    let value = match (found.next(), found.next()) {
        (entry, None) => entry.map(|e| &e.value),
        _ => return Err(roots_refused()),
    };
    let items: &[Node] = match value {
        None => &[],
        Some(value) if value.is_null() => &[],
        Some(Node {
            kind: Kind::Seq(items),
            ..
        }) => items,
        Some(_) => return Err(roots_refused()),
    };
    let held = items
        .iter()
        .map(|item| match &item.kind {
            Kind::Scalar { text, .. } => Ok(expand_home(text, home)),
            _ => Err(roots_refused()),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let at = held.iter().position(|p| p == path);
    let (index, new) = match (add, at) {
        (true, Some(_)) | (false, None) => return Ok(None),
        (true, None) => (items.len(), Some(root_item(path, home)?)),
        (false, Some(at)) => (at, None),
    };

    let mut lines = split(text);
    let nl = ending(text);
    let form = roots_form(&lines, value.is_some()).ok_or_else(roots_refused)?;
    let count = match &form {
        RootsForm::Unset { .. } | RootsForm::Bare { .. } => 0,
        RootsForm::Block { items, .. } => items.len(),
        RootsForm::Flow { items, .. } => items.len(),
    };
    if count != items.len() {
        return Err(roots_refused());
    }
    let mut expected: Vec<Node> = items.to_vec();
    let mut roots = held;
    match &new {
        Some((written, node)) => {
            expected.push(node.clone());
            roots.push(path.to_owned());
            match form {
                RootsForm::Unset { indent } => {
                    let pad = " ".repeat(indent);
                    let added = format!("{pad}{ROOTS}:{nl}{pad}  - {written}{nl}");
                    let end = file_end(&lines);
                    lines.insert(end, added);
                }
                RootsForm::Bare { at } => {
                    let line = &lines[at];
                    let (_, comment) = split_comment(after_key(line));
                    let item = format!("{}  - {written}{nl}", " ".repeat(indent_of(line)));
                    lines[at] = match comment {
                        Some(comment) => format!("{} {comment}{nl}", key_head(line)),
                        None => format!("{}{nl}", key_head(line)),
                    };
                    lines.insert(at + 1, item);
                }
                RootsForm::Block { indent, items, .. } => {
                    let last = *items.last().expect("a block list has items");
                    let item = format!("{}- {written}{nl}", " ".repeat(indent));
                    lines.insert(last + 1, item);
                }
                RootsForm::Flow {
                    at,
                    open,
                    close,
                    items,
                } => {
                    let line = &lines[at];
                    lines[at] = match items.last() {
                        Some(last) => {
                            format!("{}, {written}{}", &line[..last.end], &line[last.end..])
                        }
                        None => format!("{}{written}{}", &line[..=open], &line[close..]),
                    };
                }
            }
        }
        None => {
            expected.remove(index);
            roots.remove(index);
            match form {
                RootsForm::Block { at, items, .. } if items.len() == 1 => {
                    lines.drain(at..=items[0]);
                }
                RootsForm::Block { items, .. } => {
                    lines.remove(items[index]);
                }
                RootsForm::Flow { at, items, .. } if items.len() == 1 => {
                    lines.remove(at);
                }
                RootsForm::Flow { at, items, .. } => {
                    // The item and the comma after it, or before the last.
                    let cut = match items.get(index + 1) {
                        Some(next) => items[index].start..next.start,
                        None => items[index - 1].end..items[index].end,
                    };
                    lines[at].replace_range(cut, "");
                }
                RootsForm::Unset { .. } | RootsForm::Bare { .. } => {
                    unreachable!("a list with no items holds no directory")
                }
            }
        }
    }
    let edited = lines.concat();
    let mut tree = root.cloned();
    let changed = match expected.is_empty() {
        true => take(&mut tree, &[ROOTS]),
        false => {
            let list = Node {
                line: 0,
                kind: Kind::Seq(expected),
            };
            put(&mut tree, &[ROOTS], list)
        }
    };
    let Ok((after, false)) = yaml::parse(&edited) else {
        return Err(roots_refused());
    };
    if !changed || said(tree) != said(after) {
        return Err(roots_refused());
    }
    Ok(Some(RootsEdit {
        text: edited,
        roots: (!roots.is_empty()).then_some(roots),
    }))
}

/// How `lines` write the top-level `project_roots`, which the document
/// has if `held`; `None` for a form the list editor doesn't edit.
fn roots_form(lines: &[String], held: bool) -> Option<RootsForm> {
    let (found, indent) = find_key(lines, 0, lines.len(), ROOTS);
    let Some(at) = found else {
        // A key spelled a way the line editor doesn't find would be added
        // a second time.
        return (!held).then_some(RootsForm::Unset {
            indent: indent.unwrap_or(0),
        });
    };
    let own = indent_of(&lines[at]);
    let (inline, _) = split_comment(after_key(&lines[at]));
    // The lines under the key, items at its own indent among them.
    let under: Vec<usize> = ((at + 1)..lines.len())
        .take_while(|&i| {
            let line = &lines[i];
            is_blank_or_comment(line) || indent_of(line) > own || dash_item(line).is_some()
        })
        .filter(|&i| !is_blank_or_comment(&lines[i]))
        .collect();
    if inline.starts_with('[') {
        let (open, close, items) = flow_items(&lines[at])?;
        return under.is_empty().then_some(RootsForm::Flow {
            at,
            open,
            close,
            items,
        });
    }
    if !matches!(inline, "" | "~" | "null" | "Null" | "NULL") {
        return None;
    }
    let Some(&first) = under.first() else {
        return Some(RootsForm::Bare { at });
    };
    let indent = indent_of(&lines[first]);
    let block = inline.is_empty()
        && under.iter().all(|&i| {
            let item = dash_item(&lines[i]);
            indent_of(&lines[i]) == indent && item.is_some_and(|v| !v.starts_with(ITEM_FORMS))
        });
    block.then_some(RootsForm::Block {
        at,
        indent,
        items: under,
    })
}

/// What an item that isn't a plain or quoted scalar on its line starts
/// with, or one the list editor would misread.
const ITEM_FORMS: [char; 11] = ['{', '[', '|', '>', '&', '*', '!', '-', '?', ':', '#'];

/// The value of the block list item on `line`, `- value`, its line ending
/// dropped; `None` if it isn't one or has no value on its line.
fn dash_item(line: &str) -> Option<&str> {
    let value = line.trim_start_matches(' ').strip_prefix("- ")?;
    let value = value.trim_end_matches(['\n', '\r']).trim();
    (!value.is_empty()).then_some(value)
}

/// The bytes of the `[` and `]` of the flow list that is the value on
/// the key's `line`, and of each of its items, if it starts and ends on
/// that line with no more than a comment after it.
fn flow_items(line: &str) -> Option<(usize, usize, Vec<Range<usize>>)> {
    let body = line.trim_end_matches(['\n', '\r']);
    let start = key_head(line).len();
    let open = start + body[start..].find(|c: char| c != ' ' && c != '\t')?;
    if !body[open..].starts_with('[') {
        return None;
    }
    let trimmed = |range: Range<usize>| {
        let s = &body[range.clone()];
        let lead = s.len() - s.trim_start().len();
        range.start + lead..range.start + lead + s.trim().len()
    };
    let mut items = Vec::new();
    let mut from = open + 1;
    let mut close = None;
    let mut chars = body
        .char_indices()
        .skip_while(|&(i, _)| i <= open)
        .peekable();
    while let Some((i, c)) = chars.next() {
        let first = body[from..i].trim().is_empty();
        match c {
            '"' if first => loop {
                match chars.next()?.1 {
                    '\\' => _ = chars.next()?,
                    '"' => break,
                    _ => {}
                }
            },
            '\'' if first => loop {
                if chars.next()?.1 == '\'' {
                    match chars.peek() {
                        Some((_, '\'')) => _ = chars.next(),
                        _ => break,
                    }
                }
            },
            '[' | '{' => return None,
            '#' if body[..i].ends_with([' ', '\t']) => return None,
            ',' | ']' => {
                items.push(trimmed(from..i));
                from = i + 1;
                if c == ']' {
                    close = Some(i);
                    break;
                }
            }
            _ => {}
        }
    }
    let close = close?;
    let tail = &body[close + 1..];
    let comment = tail.trim_start().starts_with('#') && tail.starts_with([' ', '\t']);
    if !(tail.trim().is_empty() || comment) {
        return None;
    }
    // `[]` holds no items, and `[a, ]` one the editor would misplace.
    if items.len() == 1 && items[0].is_empty() {
        items.clear();
    }
    let forms = |r: &Range<usize>| r.is_empty() || body[r.clone()].starts_with(ITEM_FORMS);
    match items.iter().any(forms) {
        true => None,
        false => Some((open, close, items)),
    }
}

/// `path` as the list writes it, `~/…` under `home`, and the node that
/// reads as: a plain scalar if it reads back as itself in a block or flow
/// list and holds no space, else double-quoted.
fn root_item(path: &Path, home: &Path) -> Result<(String, Node), String> {
    let text = match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => Some("~".to_owned()),
        Ok(rest) => rest.to_str().map(|rest| format!("~/{rest}")),
        Err(_) => path.to_str().map(str::to_owned),
    };
    let Some(text) = text else {
        return Err(format!("{ROOTS} can't be written with {}", path.display()));
    };
    Ok(list_item(&text))
}

/// `text` as a list writes it, and the node that reads as.
fn list_item(text: &str) -> (String, Node) {
    let specials = [',', '[', ']', '{', '}', '#'];
    let quote = text.contains(char::is_whitespace) || text.contains(specials);
    let written = match plain(text).is_some() && !quote {
        true => text.to_owned(),
        false => double_quoted(text),
    };
    let node = Node {
        line: 0,
        kind: Kind::Scalar {
            plain: written == text,
            text: text.to_owned(),
        },
    };
    (written, node)
}

/// `items` as a list on one line: `[a, "b c"]`.
pub(crate) fn flow(items: &[String]) -> String {
    let written: Vec<String> = items.iter().map(|item| list_item(item).0).collect();
    format!("[{}]", written.join(", "))
}

/// `text` as a double-quoted YAML scalar.
fn double_quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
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
            "# mine\nagents:\n  default_mode:\n    claude: bypassPermissions  # why\n    agy: plan\n"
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
            Some("# mine\nui:\n  text_size: 14\n".to_owned())
        );
        // A section with another key stays.
        let text = "agents:\n  idle_stop: 1h\n  default_mode:\n    claude: plan\n    agy: plan\n";
        assert_eq!(
            unset(text).unwrap().unwrap(),
            "agents:\n  idle_stop: 1h\n  default_mode:\n    agy: plan\n"
        );
        // A key the file doesn't set leaves it as it is.
        assert_eq!(unset("ui:\n  text_size: 14").unwrap(), None);
        assert!(unset("agents: {default_mode: {claude: plan}}\n").is_err());
        assert!(unset("agents:\n  default_mode:\n    claude: \"plan\"\n").is_err());
    }

    #[test]
    fn the_agent_order_is_written_as_a_list_on_one_line() {
        let home = Path::new("/home/u");
        let with =
            |text: &str, value| with_setting(text, "stable", home, &[], "agents.order", value);
        assert_eq!(
            with("", Some("[codex, claude]")).unwrap(),
            "agents:\n  order: [codex, claude]\n"
        );
        // A list on the key's line is replaced, its comment kept.
        let text = "agents:\n  order: [claude,pi]  # mine\n  idle_stop: 1h\n";
        assert_eq!(
            with(text, Some("[pi]")).unwrap(),
            "agents:\n  order: [pi]  # mine\n  idle_stop: 1h\n"
        );
        assert_eq!(with(text, None).unwrap(), "agents:\n  idle_stop: 1h\n");
        // Checked as the file would be read.
        assert!(with("", Some("[]")).is_err());
        assert!(with("", Some("[claude, claude]")).is_err());
        assert!(with("", Some("[claude, nope]")).is_err());
        assert!(with("", Some("[claude, [pi]]")).is_err());
        // A block list, or a flow list over lines, is the file's to edit.
        assert!(with("agents:\n  order:\n    - claude\n", Some("[pi]")).is_err());
        assert!(with("agents:\n  order: [claude,\n    pi]\n", Some("[pi]")).is_err());
        // A list isn't a scalar setting's value.
        assert!(with_setting("", "stable", home, &[], "ui.text_size", Some("[14]")).is_err());
    }

    #[test]
    fn a_status_bar_item_is_switched_off_and_on() {
        let home = Path::new("/home/u");
        let with = |text: &str, file, on| with_status_item(text, "stable", home, file, on);
        let off = with("editor: zed\n", "disk.sh", false).unwrap();
        assert_eq!(off, "editor: zed\nstatus_bar:\n  off: [disk.sh]\n");
        // Names stay, whether or not a file has them, and so does a comment.
        let two = with("status_bar:\n  off: [gone.py]  # mine\n", "disk.sh", false);
        assert_eq!(
            two.unwrap(),
            "status_bar:\n  off: [gone.py, disk.sh]  # mine\n"
        );
        let text = "status_bar:\n  off: [a.py, b.py, a.py]\n";
        assert_eq!(
            with(text, "a.py", true).unwrap(),
            "status_bar:\n  off: [b.py]\n"
        );
        // The key goes with its last name, and its section with it.
        assert_eq!(with(&off, "disk.sh", true).unwrap(), "editor: zed\n");
        // Nothing to change changes nothing, in any form.
        let block = "status_bar:\n  off:\n    - a.py\n";
        assert_eq!(with(block, "a.py", false).unwrap(), block);
        assert_eq!(with(block, "b.py", true).unwrap(), block);
        assert!(with(block, "b.py", false).is_err());
        let channel = "channels:\n  stable:\n    status_bar: { off: [a.py] }\n";
        assert!(with(channel, "a.py", true).is_err());
        // Names YAML would read as something else are quoted.
        for name in ["my disk.sh", "a,b", "#1", "yes: no", "[x]", "~", "12"] {
            let text = with("", name, false).unwrap();
            let config = crate::parse(&text, "stable", home).config.unwrap();
            assert_eq!(config.status_bar.off, [name], "{text}");
            let text = with(&text, "disk.sh", false).unwrap();
            assert_eq!(
                with(&text, name, true).unwrap().trim_end(),
                "status_bar:\n  off: [disk.sh]"
            );
        }
    }

    #[test]
    fn a_one_line_agent_order_is_writable() {
        let home = Path::new("/home/u");
        let lock = |text: &str| {
            let parsed = crate::parse(text, "stable", home);
            let settings = crate::settings(parsed.config.as_ref().unwrap(), &parsed);
            settings
                .into_iter()
                .find(|s| s.key == "agents.order")
                .unwrap()
                .lock
        };
        assert_eq!(lock("agents:\n  order: [codex, claude]\n"), None);
        assert_eq!(
            lock("agents:\n  order:\n    - codex\n"),
            Some(crate::Lock::Form)
        );
    }

    #[test]
    fn a_setting_is_checked_written_and_reset() {
        let home = Path::new("/home/u");
        let with =
            |text: &str, key: &str, value| with_setting(text, "stable", home, &[], key, value);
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
        // An entry only the channel sets is found at the channel's line,
        // and the built-in bindings are left to the keys sheet.
        let text = "keys:\n  direct:\n    cmd-9: show-settings\nchannels:\n  stable:\n    popups:\n      top:\n        command: htop\n";
        let parsed = crate::parse(text, "stable", Path::new("/home/u"));
        let rows = crate::settings(parsed.config.as_ref().unwrap(), &parsed);
        let popup = rows
            .iter()
            .find(|r| r.key.starts_with("popups.top"))
            .unwrap();
        assert_eq!((popup.source, popup.line), (Source::Channel, Some(6)));
        let bound: Vec<_> = (rows.iter())
            .filter(|r| r.key.starts_with("keys.direct."))
            .collect();
        assert_eq!(bound.len(), 1, "{bound:?}");
        assert_eq!((bound[0].source, bound[0].line), (Source::File, Some(1)));
        assert!(
            rows.iter()
                .all(|r| r.source != Source::Default || r.line.is_none())
        );
    }

    #[test]
    fn the_edit_must_read_back_as_the_mode() {
        let home = Path::new("/home/u");
        let with = |text: &str| {
            let key = "agents.default_mode.claude";
            with_setting(text, "stable", home, &[], key, Some("bypassPermissions"))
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
        // A new section goes after a block scalar that ends the file,
        // whatever its last lines look like.
        let block = "editor: |-\n  zed\n  # literal\n";
        assert_eq!(
            with(block).unwrap(),
            "editor: |-\n  zed\n  # literal\nagents:\n  default_mode:\n    claude: bypassPermissions\n"
        );
    }

    #[test]
    fn an_edit_that_changes_anything_else_is_refused() {
        let home = Path::new("/home/u");
        let with =
            |text: &str, key: &str, value| with_setting(text, "stable", home, &[], key, value);
        let size = |text: &str, value| with(text, "ui.text_size", value);
        let form = "ui.text_size is written in a form chasm doesn't edit";
        // Another channel's block scalar, which the settings in force
        // don't show, and a key the line editor would add inside it.
        let other = "agents:\n  idle_stop: 1h\nchannels:\n  dev:\n    editor: |+\n      zed\n\n";
        assert_eq!(
            size(other, Some("16")).unwrap(),
            format!("{other}ui:\n  text_size: 16\n")
        );
        let inside = "ui:\n  usage_meters: stacked\n  note: |-\n    zed\n    # literal\n";
        assert_eq!(size(inside, Some("16")).unwrap_err(), form);
        // A key spelled a way the line editor doesn't find would be
        // added a second time, and a reset would do nothing.
        for text in [
            "\"ui\":\n  text_size: 14\n",
            "ui :\n  text_size: 14\n",
            "\u{feff}ui:\n  text_size: 14\n",
        ] {
            assert_eq!(size(text, Some("16")).unwrap_err(), form, "{text:?}");
            assert_eq!(size(text, None).unwrap_err(), form, "{text:?}");
        }
        // A key written twice, a later document, and a list at the key's
        // own indent.
        let twice = "ui:\n  text_size: 14\nui:\n  text_size: 16\n";
        assert_eq!(size(twice, Some("16")).unwrap_err(), form);
        assert_eq!(size(twice, None).unwrap_err(), form);
        let documents = "ui:\n  text_size: 14\n---\nagents:\n  direnv: true\n";
        assert!(with(documents, "agents.direnv", None).is_err());
        assert!(size(documents, Some("16")).is_err());
        assert!(with("project_roots:\n- ~/code\n", "editor", Some("zed")).is_ok());
        // Each is locked on the settings page too.
        for text in [inside, "\"ui\":\n  text_size: 14\n", twice, documents] {
            let parsed = crate::parse(text, "stable", home);
            assert!(parsed.unwritable.contains("ui.text_size"), "{text:?}");
        }
    }

    #[test]
    fn a_reset_keeps_a_section_s_comments() {
        let unset = |text: &str| unset_scalar(text, &["ui", "text_size"]).unwrap().unwrap();
        assert_eq!(
            unset("ui:\n  text_size: 14\n  # usage_meters: stacked\nagents:\n  idle_stop: 1h\n"),
            "ui:\n  # usage_meters: stacked\nagents:\n  idle_stop: 1h\n"
        );
        assert_eq!(
            unset("ui: # appearance\n  text_size: 14\n"),
            "ui: # appearance\n"
        );
        // A key with no value is a line to take out like any other.
        assert_eq!(unset("ui:\n  text_size:\n"), "");
        let home = Path::new("/home/u");
        let text = "ui: # appearance\n  text_size: 14\n";
        assert_eq!(
            with_setting(text, "stable", home, &[], "ui.text_size", None).unwrap(),
            "ui: # appearance\n"
        );
    }

    #[test]
    fn line_endings_and_comment_columns_are_kept() {
        let size = |text: &str| set_scalar(text, &["ui", "text_size"], "16").unwrap();
        assert_eq!(
            size("ui:\r\n  text_size: 14      # big\r\n"),
            "ui:\r\n  text_size: 16      # big\r\n"
        );
        assert_eq!(
            size("agents:\r\n  idle_stop: 1h"),
            "agents:\r\n  idle_stop: 1h\r\nui:\r\n  text_size: 16\r\n"
        );
        assert_eq!(
            size("ui:\n  text_size: # none\n"),
            "ui:\n  text_size: 16 # none\n"
        );
    }

    fn add(text: &str, path: &str) -> Result<String, String> {
        let home = Path::new(crate::tests::HOME);
        with_project_root(text, "stable", home, &crate::expand_home(path, home), true)
    }

    fn remove(text: &str, path: &str) -> Result<String, String> {
        let home = Path::new(crate::tests::HOME);
        with_project_root(text, "stable", home, &crate::expand_home(path, home), false)
    }

    #[test]
    fn a_root_starts_a_block_list_at_the_end_of_the_file() {
        assert_eq!(add("", "~/work").unwrap(), "project_roots:\n  - ~/work\n");
        assert_eq!(
            add("# mine\nui:\n  text_size: 14", "~/work").unwrap(),
            "# mine\nui:\n  text_size: 14\nproject_roots:\n  - ~/work\n"
        );
        assert_eq!(
            add("---\nui:\n  text_size: 14\n...\n", "~/work").unwrap(),
            "---\nui:\n  text_size: 14\nproject_roots:\n  - ~/work\n...\n"
        );
        // A key with no value is filled, keeping its comment.
        for (text, written) in [
            ("project_roots:\n", "project_roots:\n  - ~/work\n"),
            ("project_roots: ~\n", "project_roots:\n  - ~/work\n"),
            (
                "project_roots: null  # later\nui:\n  text_size: 14\n",
                "project_roots: # later\n  - ~/work\nui:\n  text_size: 14\n",
            ),
        ] {
            assert_eq!(add(text, "~/work").unwrap(), written, "{text:?}");
        }
        // An empty flow list stays one.
        assert_eq!(
            add("project_roots: [] # none yet\n", "~/work").unwrap(),
            "project_roots: [~/work] # none yet\n"
        );
    }

    #[test]
    fn a_root_goes_after_the_last_item_of_a_block_list() {
        let text = "project_roots:\n  - ~/code\n  # - ~/old\n\nui:\n  text_size: 14\n";
        assert_eq!(
            add(text, "~/srv/work").unwrap(),
            "project_roots:\n  - ~/code\n  - ~/srv/work\n  # - ~/old\n\nui:\n  text_size: 14\n"
        );
        // Items at the key's own indent, and a list that ends the file.
        assert_eq!(
            add("project_roots:\n- ~/code # main\n- ~/a\n", "~/work").unwrap(),
            "project_roots:\n- ~/code # main\n- ~/a\n- ~/work\n"
        );
        assert_eq!(
            add("project_roots:\n    - \"~/a\"", "~/b").unwrap(),
            "project_roots:\n    - \"~/a\"\n    - ~/b\n"
        );
    }

    #[test]
    fn a_root_goes_at_the_end_of_a_flow_list() {
        assert_eq!(
            add("project_roots: [~/code, ~/a]  # mine\n", "~/work").unwrap(),
            "project_roots: [~/code, ~/a, ~/work]  # mine\n"
        );
        assert_eq!(
            add("project_roots: [ \"~/a, b\" ]\n", "~/c").unwrap(),
            "project_roots: [ \"~/a, b\", ~/c ]\n"
        );
    }

    #[test]
    fn a_root_the_list_holds_is_not_added_again() {
        let absolute = format!("project_roots: [{}/work/]\n", crate::tests::HOME);
        for text in [
            "project_roots: [~/work]\n",
            &absolute,
            "project_roots:\n  - '~/work'\n",
            "project_roots:\n  - \"~/work\"\n",
        ] {
            assert_eq!(add(text, "~/work").unwrap(), text, "{text:?}");
            assert_eq!(add(text, "~/work/").unwrap(), text, "{text:?}");
        }
        // As is one not there taken out.
        for text in [
            "",
            "ui:\n  text_size: 14\n",
            "project_roots: []\n",
            "project_roots:\n",
        ] {
            assert_eq!(remove(text, "~/work").unwrap(), text, "{text:?}");
        }
        assert_eq!(
            remove("project_roots: [~/a]\n", "~/work").unwrap(),
            "project_roots: [~/a]\n"
        );
    }

    #[test]
    fn roots_under_home_are_written_with_a_tilde() {
        assert_eq!(add("", "~").unwrap(), "project_roots:\n  - \"~\"\n");
        assert_eq!(add("", "~/a/b").unwrap(), "project_roots:\n  - ~/a/b\n");
        let adjacent = format!("{}ser", crate::tests::HOME);
        assert_eq!(
            add("", &adjacent).unwrap(),
            format!("project_roots:\n  - {adjacent}\n")
        );
        assert_eq!(
            add("", "relative").unwrap_err(),
            "expected an absolute directory, not \"relative\""
        );
    }

    #[test]
    fn a_root_yaml_would_misread_is_quoted_and_reads_back() {
        let home = Path::new(crate::tests::HOME);
        for (path, written) in [
            ("~/my work", "\"~/my work\""),
            ("~/a #b", "\"~/a #b\""),
            ("~/srv/a#b", "\"~/srv/a#b\""),
            ("~/srv/a: b", "\"~/srv/a: b\""),
            ("~/srv/a,b", "\"~/srv/a,b\""),
            ("~/srv/[x]", "\"~/srv/[x]\""),
            #[cfg(unix)]
            ("/srv/\"q\"\\", "/srv/\"q\"\\"),
            #[cfg(unix)]
            ("/srv/\"q\" #\\", "\"/srv/\\\"q\\\" #\\\\\""),
            // Plain where quotes and backslashes read as themselves.
            ("~/srv/\"q\"\\end", "~/srv/\"q\"\\end"),
            ("~/srv/\"q\" #\\end", "\"~/srv/\\\"q\\\" #\\\\end\""),
            ("~/srv/tab\there", "\"~/srv/tab\\there\""),
            ("~/srv/x ", "\"~/srv/x \""),
        ] {
            for text in ["", "project_roots: [~/a]\n", "project_roots:\n  - ~/a\n"] {
                let added = add(text, path).unwrap();
                assert!(added.contains(written), "{added:?} lacks {written:?}");
                let roots = crate::parse(&added, "stable", home)
                    .config
                    .unwrap()
                    .project_roots;
                assert!(
                    roots.unwrap().contains(&crate::expand_home(path, home)),
                    "{added:?}"
                );
                // And it can be found again to take out.
                assert_eq!(remove(&added, path).unwrap(), text, "{added:?}");
            }
        }
    }

    #[test]
    fn a_root_is_taken_out_of_its_list() {
        let text =
            "project_roots:\n  - ~/a\n  - ~/work # main\n  - \"~/b\"\nui:\n  text_size: 14\n";
        assert_eq!(
            remove(text, "~/work").unwrap(),
            "project_roots:\n  - ~/a\n  - \"~/b\"\nui:\n  text_size: 14\n"
        );
        assert_eq!(
            remove(text, "~/b").unwrap(),
            "project_roots:\n  - ~/a\n  - ~/work # main\nui:\n  text_size: 14\n"
        );
        let flow = "project_roots: [~/a, ~/work, '~/b']  # mine\n";
        assert_eq!(
            remove(flow, "~/a").unwrap(),
            "project_roots: [~/work, '~/b']  # mine\n"
        );
        assert_eq!(
            remove(flow, "~/work/").unwrap(),
            "project_roots: [~/a, '~/b']  # mine\n"
        );
        assert_eq!(
            remove(flow, "~/b").unwrap(),
            "project_roots: [~/a, ~/work]  # mine\n"
        );
    }

    #[test]
    fn taking_out_the_last_root_takes_out_the_key() {
        assert_eq!(remove("project_roots: [~/work]\n", "~/work").unwrap(), "");
        assert_eq!(
            remove("ui:\n  text_size: 14\nproject_roots: [~/a] # one\n", "~/a").unwrap(),
            "ui:\n  text_size: 14\n"
        );
        assert_eq!(
            remove(
                "project_roots: # mine\n  # the one\n  - ~/a\n\n# after\nui:\n  text_size: 14\n",
                "~/a"
            )
            .unwrap(),
            "\n# after\nui:\n  text_size: 14\n"
        );
        assert_eq!(remove("project_roots:\n- ~/a\n", "~/a").unwrap(), "");
        // Which reads as no roots.
        let parsed = crate::parse("", "stable", Path::new(crate::tests::HOME));
        assert_eq!(parsed.config.unwrap().project_roots, None);
    }

    #[test]
    fn roots_keep_crlf_line_endings() {
        assert_eq!(
            add("ui:\r\n  text_size: 14", "~/a").unwrap(),
            "ui:\r\n  text_size: 14\r\nproject_roots:\r\n  - ~/a\r\n"
        );
        assert_eq!(
            add(
                "project_roots:\r\n  - ~/a\r\nui:\r\n  text_size: 14\r\n",
                "~/b"
            )
            .unwrap(),
            "project_roots:\r\n  - ~/a\r\n  - ~/b\r\nui:\r\n  text_size: 14\r\n"
        );
        assert_eq!(
            add("project_roots: [~/a] # x\r\n", "~/b").unwrap(),
            "project_roots: [~/a, ~/b] # x\r\n"
        );
        assert_eq!(
            add("project_roots: ~\r\n", "~/b").unwrap(),
            "project_roots:\r\n  - ~/b\r\n"
        );
        assert_eq!(
            remove("project_roots:\r\n  - ~/a\r\n  - ~/b\r\n", "~/a").unwrap(),
            "project_roots:\r\n  - ~/b\r\n"
        );
    }

    #[test]
    fn roots_the_channel_sets_are_refused() {
        let text = "project_roots: [~/a]\nchannels:\n  stable:\n    project_roots: [~/b]\n";
        let channel = "project_roots is set elsewhere in the file, under channels.stable";
        assert_eq!(add(text, "~/c").unwrap_err(), channel);
        assert_eq!(remove(text, "~/a").unwrap_err(), channel);
        // Another channel's entry doesn't apply.
        let other = "project_roots: [~/a]\nchannels:\n  dev:\n    project_roots: [~/b]\n";
        assert_eq!(
            add(other, "~/c").unwrap(),
            "project_roots: [~/a, ~/c]\nchannels:\n  dev:\n    project_roots: [~/b]\n"
        );
    }

    #[test]
    fn roots_in_forms_it_cant_edit_are_refused() {
        let form = "project_roots is written in a form chasm doesn't edit";
        for text in [
            // A flow list over lines, and one with a comment inside.
            "project_roots: [~/a,\n  ~/b]\n",
            "project_roots: [\n  ~/a\n]\n",
            // Anchors, aliases and tags.
            "project_roots: &r [~/a]\n",
            "base: &r ~/a\nproject_roots: [*r]\n",
            "base: &r ~/a\nproject_roots:\n  - *r\n",
            "project_roots:\n  - &r ~/a\n",
            "project_roots: !!seq [~/a]\n",
            "project_roots:\n  - !!str ~/a\n",
            // An item over two lines, and one on the line after its dash.
            "project_roots:\n  - ~/a\n    b\n",
            "project_roots:\n  -\n    ~/a\n",
            // Items at two indents.
            "project_roots:\n  - ~/a\n   - ~/b\n",
            // The key twice, spelled another way, and a later document.
            "project_roots: [~/a]\nproject_roots: [~/b]\n",
            "\"project_roots\": [~/a]\n",
            "project_roots : [~/a]\n",
            "project_roots: [~/a]\n---\nui:\n  text_size: 14\n",
            // A mapping where the list goes.
            "project_roots:\n  a: ~/a\n",
        ] {
            assert_eq!(add(text, "~/c").unwrap_err(), form, "{text:?}");
        }
        // A flow list over lines can't lose an item either.
        assert_eq!(
            remove("project_roots: [~/a,\n  ~/b]\n", "~/a").unwrap_err(),
            form
        );
        // A list that doesn't read as directories, and a file that doesn't
        // read.
        assert!(add("project_roots: ~/code\n", "~/c").is_err());
        assert!(add("project_roots: [code]\n", "~/c").is_err());
        assert!(add("project_roots: |\n  ~/a\n", "~/c").is_err());
        assert_eq!(
            add("ui: [\n", "~/c").unwrap_err(),
            "project_roots can't be written: the file doesn't read"
        );
    }

    #[test]
    fn the_roots_setting_is_locked_as_the_list_editor_would_refuse_it() {
        use crate::Lock;
        let home = Path::new(crate::tests::HOME);
        let lock = |text: &str| {
            let parsed = crate::parse(text, "stable", home);
            let rows = crate::settings(parsed.config.as_ref().unwrap(), &parsed);
            let row = rows.iter().find(|r| r.key == "project_roots").unwrap();
            (row.lock, row.value.clone())
        };
        assert_eq!(lock(""), (None, "none".to_owned()));
        assert_eq!(lock("project_roots: []\n").0, None);
        let drive = if cfg!(windows) { "C:" } else { "" };
        assert_eq!(
            lock(&format!("project_roots:\n  - {drive}/x\n  - {drive}/x/x\n")).0,
            None
        );
        assert_eq!(lock("project_roots: [~/a]  # mine\n").0, None);
        assert_eq!(lock("project_roots: [~/a,\n  ~/b]\n").0, Some(Lock::Form));
        assert_eq!(
            lock("project_roots: [~/a]\n---\nui: {}\n").0,
            Some(Lock::Form)
        );
        assert_eq!(
            lock("channels:\n  stable:\n    project_roots: [~/b]\n").0,
            Some(Lock::Channel)
        );
    }

    #[test]
    fn a_font_the_machine_lacks_can_be_written_and_reset() {
        let home = Path::new(crate::tests::HOME);
        let key = "terminal.font_family";
        let set = with_setting("", "stable", home, &[], key, Some("Nope Mono")).unwrap();
        assert_eq!(set, "terminal:\n  font_family: Nope Mono\n");
        assert_eq!(
            with_setting(&set, "stable", home, &[], key, None).unwrap(),
            ""
        );
    }
}
