//! Writing `status_bar.left` and `status_bar.right`: a name moved within
//! its list, into the other, in or out, whether the file writes them as
//! block lists or on one line.

use std::path::Path;

use chasm_model::config::{BarEntry, BarLayout, BarMove, BarSide};

use super::{
    ListForm, dash_item, ending, flow, key_head, list_form, list_item, no_new_problems, said,
    set_scalar, split, split_comment, take, unset_scalar, unwritable,
};
use crate::Source;
use crate::yaml::{self, Kind, Node};

const SIDES: [BarSide; 2] = [BarSide::Left, BarSide::Right];

fn path(side: BarSide) -> [&'static str; 2] {
    match side {
        BarSide::Left => ["status_bar", "left"],
        BarSide::Right => ["status_bar", "right"],
    }
}

fn refused(side: BarSide) -> String {
    format!(
        "{} is written in a form chasm doesn't edit",
        path(side).join(".")
    )
}

/// `text` with `entry` moved in the status bar as `to` says. A side the
/// file lists is changed item by item, its other lines and comments kept.
/// One it leaves out is written only if the bar can't be said without it,
/// and lists chasm wrote go once they say what the usual bar has. The edit
/// is read back to check that it says that bar and nothing else changed.
pub fn with_status_bar(
    text: &str,
    channel: &str,
    home: &Path,
    entry: &BarEntry,
    to: &BarMove,
) -> Result<String, String> {
    let before = crate::parse(text, channel, home);
    for side in SIDES {
        let key = path(side).join(".");
        if before.source(&key) == Source::Channel {
            return Err(format!(
                "{key} is set elsewhere in the file, under channels.{channel}"
            ));
        }
    }
    let unread = || "status_bar can't be written: the file doesn't read".to_owned();
    let Some(config) = &before.config else {
        return Err(unread());
    };
    let now = config.status_bar.layout();
    let wanted = now.moved(entry, to);
    if wanted == now {
        return Ok(text.to_owned());
    }
    let (root, more) = yaml::parse(text).map_err(|_| unread())?;
    if more {
        return Err(refused(BarSide::Left));
    }
    let set: Vec<_> = (SIDES.into_iter())
        .filter(|side| config.status_bar.side(*side).is_some())
        .collect();

    let mut edited = text.to_owned();
    if wanted.is_default() && set.iter().all(|side| plainly_written(text, *side)) {
        for side in &set {
            edited = unset_scalar(&edited, &path(*side))?.unwrap_or(edited);
        }
    } else {
        let mut item = Item::new(entry);
        for side in &set {
            while let Some(taken) = take_item(&mut edited, *side, entry)? {
                item = taken;
            }
        }
        for side in listed(&set, &wanted) {
            if !set.contains(&side) {
                let names: Vec<_> = wanted.side(side).iter().map(BarEntry::to_string).collect();
                edited = set_scalar(&edited, &path(side), &flow(&names))?;
            } else if let Some(at) = wanted.side(side).iter().position(|e| e == entry) {
                put_item(
                    &mut edited,
                    side,
                    &item,
                    entry,
                    &wanted.side(side)[at + 1..],
                )?;
            }
        }
    }

    let after = crate::parse(&edited, channel, home);
    let layout = after.config.as_ref().map(|c| c.status_bar.layout());
    let others = |mut root: Option<Node>| {
        for side in SIDES {
            take(&mut root, &path(side));
        }
        said(root)
    };
    let kept = match yaml::parse(&edited) {
        Ok((after, false)) => others(after) == others(root),
        _ => false,
    };
    match layout == Some(wanted) && kept && no_new_problems(&before, &after) {
        true => Ok(edited),
        false => Err(refused(set.first().copied().unwrap_or(BarSide::Left))),
    }
}

/// The sides the file lists to say `wanted`: those it does already, and as
/// few more as that takes.
fn listed(set: &[BarSide], wanted: &BarLayout) -> Vec<BarSide> {
    let [left, right] = SIDES;
    let choices = [vec![left], vec![right], vec![left, right]];
    let says = |listed: &Vec<BarSide>| {
        let side = |side| listed.contains(&side).then(|| wanted.side(side));
        set.iter().all(|side| listed.contains(side))
            && BarLayout::of(side(left), side(right)) == *wanted
    };
    choices.into_iter().find(says).unwrap_or(SIDES.into())
}

/// Whether the list editor can't change the list of `side` in `text`, the
/// document `root`.
pub(crate) fn bar_unwritable(text: &str, root: Option<&Node>, side: BarSide) -> bool {
    match held(root, side) {
        Some(_) => List::read(text, side).is_err(),
        None => unwritable(text, root, &path(side)),
    }
}

/// The items the document `root` lists for `side`.
fn held(root: Option<&Node>, side: BarSide) -> Option<&[Node]> {
    let mut node = root?;
    for key in path(side) {
        let Kind::Map(entries) = &node.kind else {
            return None;
        };
        node = &entries.iter().find(|e| e.key == key)?.value;
    }
    match &node.kind {
        Kind::Seq(items) => Some(items),
        _ => None,
    }
}

/// Whether the file has `side` as chasm writes it: on one line, with no
/// comment.
fn plainly_written(text: &str, side: BarSide) -> bool {
    let Ok(List { lines, form, .. }) = List::read(text, side) else {
        return false;
    };
    let ListForm::Flow { at, close, .. } = form else {
        return false;
    };
    lines[at][close + 1..].trim().is_empty()
}

/// The list of a side the file has.
struct List {
    lines: Vec<String>,
    form: ListForm,
    /// What each item names, `None` for one that names nothing.
    names: Vec<Option<BarEntry>>,
}

impl List {
    fn read(text: &str, side: BarSide) -> Result<Self, String> {
        let refused = || refused(side);
        let (root, _) = yaml::parse(text).map_err(|_| refused())?;
        let names: Vec<_> = (held(root.as_ref(), side).ok_or_else(refused)?.iter())
            .map(|item| match &item.kind {
                Kind::Scalar { text, .. } => text.trim().parse().ok(),
                _ => None,
            })
            .collect();
        let lines = split(text);
        let form = list_form(&lines, &path(side), true).ok_or_else(refused)?;
        let count = match &form {
            ListForm::Unset { .. } | ListForm::Bare { .. } => return Err(refused()),
            ListForm::Block { items, .. } => items.len(),
            ListForm::Flow { items, .. } => items.len(),
        };
        match count == names.len() {
            true => Ok(Self { lines, form, names }),
            false => Err(refused()),
        }
    }
}

/// An item as a block list writes it.
struct Item {
    /// The comment lines right above it, without their indent.
    above: Vec<String>,
    /// What follows its dash: its name, and a comment after that.
    line: String,
}

impl Item {
    fn new(entry: &BarEntry) -> Self {
        Self {
            above: Vec::new(),
            line: list_item(&entry.to_string()).0,
        }
    }
}

/// The first line that belongs to the item on line `items[index]` of a
/// block list: the comments right above it are its own, but those above
/// the first item are the list's.
fn item_start(lines: &[String], items: &[usize], index: usize) -> usize {
    let at = items[index];
    let Some(before) = index.checked_sub(1).map(|i| items[i]) else {
        return at;
    };
    let comments = (lines[before + 1..at].iter().rev())
        .take_while(|line| line.trim_start().starts_with('#'))
        .count();
    at - comments
}

/// Takes the first item naming `entry` out of the list of `side`, which
/// stays, empty, without its last.
fn take_item(text: &mut String, side: BarSide, entry: &BarEntry) -> Result<Option<Item>, String> {
    let List {
        mut lines,
        form,
        names,
    } = List::read(text, side)?;
    let Some(index) = names.iter().position(|name| name.as_ref() == Some(entry)) else {
        return Ok(None);
    };
    let mut item = Item::new(entry);
    match form {
        ListForm::Block { at, items, .. } => {
            let nl = ending(text);
            let start = item_start(&lines, &items, index);
            let mut own: Vec<String> = lines.drain(start..=items[index]).collect();
            let line = own.pop().expect("an item has a line");
            item.line = dash_item(&line).unwrap_or(&item.line).to_owned();
            item.above = own.iter().map(|l| l.trim().to_owned()).collect();
            if items.len() == 1 {
                let head = key_head(&lines[at]).to_owned();
                let (_, comment) = split_comment(&lines[at][head.len()..]);
                let comment = comment.map(|c| format!(" {}", c.trim_end()));
                lines[at] = format!("{head} []{}{nl}", comment.unwrap_or_default());
            }
        }
        ListForm::Flow { at, items, .. } => {
            // With the comma after it, or before the last.
            let cut = match (items.get(index + 1), index.checked_sub(1)) {
                (Some(next), _) => items[index].start..next.start,
                (None, Some(before)) => items[before].end..items[index].end,
                (None, None) => items[index].clone(),
            };
            lines[at].replace_range(cut, "");
        }
        ListForm::Unset { .. } | ListForm::Bare { .. } => return Err(refused(side)),
    }
    *text = lines.concat();
    Ok(Some(item))
}

/// Puts `item`, which names `entry`, into the list of `side`, before the
/// first of `next` that it has, or at its end.
fn put_item(
    text: &mut String,
    side: BarSide,
    item: &Item,
    entry: &BarEntry,
    next: &[BarEntry],
) -> Result<(), String> {
    let List {
        mut lines,
        form,
        names,
    } = List::read(text, side)?;
    let before =
        (next.iter()).find_map(|next| names.iter().position(|name| name.as_ref() == Some(next)));
    match form {
        ListForm::Block { indent, items, .. } => {
            let nl = ending(text);
            let pad = " ".repeat(indent);
            let own = (item.above.iter().map(|line| format!("{pad}{line}{nl}")))
                .chain([format!("{pad}- {}{nl}", item.line)]);
            let at = match before {
                Some(index) => item_start(&lines, &items, index),
                None => items.last().map_or(lines.len(), |last| last + 1),
            };
            lines.splice(at..at, own);
        }
        ListForm::Flow {
            at, open, items, ..
        } => {
            let written = list_item(&entry.to_string()).0;
            let (at_byte, written) = match (before, items.last()) {
                (Some(index), _) => (items[index].start, format!("{written}, ")),
                (None, Some(last)) => (last.end, format!(", {written}")),
                (None, None) => (open + 1, written),
            };
            lines[at].insert_str(at_byte, &written);
        }
        ListForm::Unset { .. } | ListForm::Bare { .. } => return Err(refused(side)),
    }
    *text = lines.concat();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = "/home/u";

    fn with(text: &str, entry: &str, to: BarMove) -> Result<String, String> {
        with_status_bar(
            text,
            "stable",
            Path::new(HOME),
            &entry.parse().unwrap(),
            &to,
        )
    }

    fn show() -> BarMove {
        BarMove::Show { side: None }
    }

    fn to(side: BarSide, before: &str) -> BarMove {
        BarMove::To {
            side,
            before: (!before.is_empty()).then(|| before.parse().unwrap()),
        }
    }

    use BarSide::{Left, Right};

    #[test]
    fn only_the_side_that_changes_is_written_and_goes_with_the_change() {
        let on = with("editor: zed\n", "disk.sh", show()).unwrap();
        assert_eq!(
            on,
            "editor: zed\nstatus_bar:\n  left: [connection, agents, memory, pull_request, disk.sh]\n"
        );
        assert_eq!(
            with(&on, "disk.sh", BarMove::Hide {}).unwrap(),
            "editor: zed\n"
        );
        let right = with("", "disk.sh", BarMove::Show { side: Some(Right) }).unwrap();
        assert_eq!(right, "status_bar:\n  right: [disk.sh, update, usage]\n");
        assert_eq!(
            with("", "memory", BarMove::Hide {}).unwrap(),
            "status_bar:\n  left: [connection, agents, pull_request]\n"
        );
        // One side says it all here too: the other leaves out what it lists.
        assert_eq!(
            with("", "usage", to(Left, "agents")).unwrap(),
            "status_bar:\n  left: [connection, usage, agents, memory, pull_request]\n"
        );
        let both = with(&right, "memory", BarMove::Hide {}).unwrap();
        assert_eq!(
            both,
            "status_bar:\n  right: [disk.sh, update, usage]\n  left: [connection, agents, pull_request]\n"
        );
        // Beside the section's other settings.
        let style = "status_bar:\n  usage:\n    style: stacked\n";
        let on = with(style, "a b.py", show()).unwrap();
        assert_eq!(
            on,
            format!("{style}  left: [connection, agents, memory, pull_request, \"a b.py\"]\n")
        );
        assert_eq!(with(&on, "a b.py", BarMove::Hide {}).unwrap(), style);
    }

    #[test]
    fn a_list_on_one_line_keeps_its_line() {
        let text = "status_bar:\n  left: [agents,  a.sh, memory]  # mine\n  right: []\n";
        for (entry, to, want) in [
            (
                "a.sh",
                BarMove::Hide {},
                "left: [agents,  memory]  # mine\n  right: []",
            ),
            (
                "memory",
                BarMove::Hide {},
                "left: [agents,  a.sh]  # mine\n  right: []",
            ),
            (
                "memory",
                to(Left, "agents"),
                "left: [memory, agents,  a.sh]  # mine\n  right: []",
            ),
            (
                "agents",
                to(Left, ""),
                "left: [a.sh, memory, agents]  # mine\n  right: []",
            ),
            (
                "./up",
                to(Right, ""),
                "left: [agents,  a.sh, memory]  # mine\n  right: [./up]",
            ),
            (
                "a.sh",
                to(Right, ""),
                "left: [agents,  memory]  # mine\n  right: [a.sh]",
            ),
        ] {
            assert_eq!(
                with(text, entry, to.clone()).unwrap(),
                format!("status_bar:\n  {want}\n"),
                "{entry} {to:?}"
            );
        }
        let one = "status_bar:\n  left: [a.sh]\n  right: [usage]\n";
        assert_eq!(
            with(one, "a.sh", BarMove::Hide {}).unwrap(),
            "status_bar:\n  left: []\n  right: [usage]\n"
        );
        // One that says the usual bar stays if there is a comment on it.
        let mine = "status_bar:\n  right: [a.sh, update, usage]  # mine\n";
        assert_eq!(
            with(mine, "a.sh", BarMove::Hide {}).unwrap(),
            "status_bar:\n  right: [update, usage]  # mine\n"
        );
    }

    #[test]
    fn a_block_list_moves_lines_with_their_comments() {
        let text = "\
status_bar:
  # what I look at
  left:
    # from the left
    - agents
    - a.sh  # disk

    # the build box
    # at home
    - \"b.py\"
    - memory
  right:
  - usage
editor: zed
";
        let moved = with(text, "b.py", to(Left, "agents")).unwrap();
        assert_eq!(
            moved,
            "\
status_bar:
  # what I look at
  left:
    # from the left
    # the build box
    # at home
    - \"b.py\"
    - agents
    - a.sh  # disk

    - memory
  right:
  - usage
editor: zed
"
        );
        let over = with(text, "a.sh", to(Right, "")).unwrap();
        assert!(
            over.contains("    - agents\n\n    # the build box"),
            "{over}"
        );
        assert!(
            over.contains("  right:\n  - usage\n  - a.sh  # disk\neditor"),
            "{over}"
        );
        let before = with(text, "usage", to(Left, "b.py")).unwrap();
        assert!(
            before.contains("# disk\n\n    - usage\n    # the build box\n"),
            "{before}"
        );
        assert!(before.contains("  right: []\neditor"), "{before}");
        let back = with(&before, "usage", to(Right, "")).unwrap();
        assert!(back.contains("  right: [usage]\neditor"), "{back}");
    }

    #[test]
    fn what_names_nothing_stays_and_every_naming_goes() {
        let text = "status_bar:\n  left: [memroy, a.sh, agents, a.sh]\n  right: [a.sh, usage]\n";
        assert_eq!(
            with(text, "a.sh", BarMove::Hide {}).unwrap(),
            "status_bar:\n  left: [memroy, agents]\n  right: [usage]\n"
        );
        assert_eq!(
            with(text, "agents", to(Right, "")).unwrap(),
            "status_bar:\n  left: [memroy, a.sh, a.sh]\n  right: [a.sh, usage, agents]\n"
        );
    }

    #[test]
    fn what_changes_nothing_or_cant_be_written_is_left() {
        for text in [
            "",
            "status_bar: { left: [agents] }\n",
            "status_bar:\n  left: [agents,\n    memory]\n",
        ] {
            assert_eq!(with(text, "agents", show()).unwrap(), text);
            assert_eq!(with(text, "a.sh", BarMove::Hide {}).unwrap(), text);
        }
        for text in [
            "status_bar: { left: [agents] }\n",
            "status_bar:\n  left: [agents,\n    memory]\n",
            "status_bar:\n  left: &a [agents]\n",
            "channels:\n  stable:\n    status_bar: { left: [agents] }\n",
            "- a\n",
        ] {
            assert!(with(text, "a.sh", show()).is_err(), "{text}");
            let parsed = crate::parse(text, "stable", Path::new(HOME));
            let locked = parsed.unwritable.contains("status_bar.left")
                || parsed.source("status_bar.left") == Source::Channel
                || parsed.config.is_none();
            assert!(locked, "{text}");
        }
        for text in [
            "status_bar:\n  left:\n    - agents\n",
            "status_bar:\n  left: [a.sh]\n",
            "",
        ] {
            let parsed = crate::parse(text, "stable", Path::new(HOME));
            assert!(!parsed.unwritable.contains("status_bar.left"), "{text}");
        }
    }

    #[test]
    fn a_name_yaml_would_read_as_something_else_is_quoted() {
        for name in [
            "my disk.sh",
            "a,b.sh",
            "#1.sh",
            "yes: no.py",
            "[x].py",
            "./~",
            "1.5",
        ] {
            let on = with("status_bar:\n  left:\n    - agents\n", name, show()).unwrap();
            let on = with(&on, name, to(Right, "")).unwrap();
            let config = crate::parse(&on, "stable", Path::new(HOME)).config.unwrap();
            let right = config.status_bar.layout().right;
            assert_eq!(right.last(), Some(&name.parse().unwrap()), "{on}");
        }
    }
}
