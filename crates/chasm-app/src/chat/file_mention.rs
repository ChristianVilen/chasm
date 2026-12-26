//! How a mention of a file or folder, `@path` or `@"a path"`, shows: as a
//! chip with an icon, the file's name and its folder's, faint, and the
//! whole path, `~` for home, in its tooltip. The composer, sent prompts
//! and History draw it the same way; the text stays as typed. A mention
//! of a session is drawn as the same chip; see [`super::session_mention`].
//!
//! A click on a sent prompt's chip opens the file as a link to it does,
//! in the changes panel's viewer; with [`super::file_links::EDIT_CLICK`]
//! in the editor. A right-click opens the file's menu.
//!
//! Whether the path exists is asked off the main thread and kept for a
//! while; until it is known the chip shows as if it did.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chasm_ui::inline_text::{self, Link, LinkAction, Segment};
use gpui::{App, Hsla, SharedString, px};

use crate::icons::Icon;
use crate::style;

/// A mentioned path, resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mention {
    /// Where it is.
    pub path: PathBuf,
    /// The whole path, with `~` for home.
    pub shown: String,
    /// The file's or folder's name.
    pub name: String,
    /// The name of the folder it is in, `~` for home; none at the root.
    pub parent: Option<String>,
    /// It ends in `/`, which names a folder.
    pub folder: bool,
}

/// Longest name a chip shows whole; a longer one loses its middle.
const NAME_MAX: usize = 40;
/// Longest folder name a chip shows whole; a longer one loses its end.
const PARENT_MAX: usize = 24;

/// `typed`, a mention's path, as the agent working in `cwd` reads it:
/// from `~`, from the root, or from `cwd`. `home` is
/// [`SERVER_HOME`](crate::paths::SERVER_HOME) for an agent on a server.
pub fn resolve(typed: &str, cwd: &Path, home: Option<&Path>) -> Option<Mention> {
    let folder = typed.ends_with('/') && typed.len() > 1;
    let trimmed = match typed.trim_end_matches('/') {
        "" => "/",
        t => t,
    };
    let path = match crate::paths::expand_tilde(trimmed, home)? {
        p if p.is_absolute() || crate::paths::is_tilded(trimmed) => p,
        p => cwd.join(p),
    };
    let shown = match home.map(|h| path.strip_prefix(h)) {
        Some(Ok(rest)) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(Ok(rest)) => format!("~/{}", rest.display()),
        _ => path.display().to_string(),
    };
    let name = crate::paths::basename(trimmed).to_owned();
    let parent = path.parent().and_then(|p| match p {
        p if Some(p) == home => Some("~".to_owned()),
        p => p.file_name().map(|n| n.to_string_lossy().into_owned()),
    });
    Some(Mention {
        path,
        shown,
        name,
        parent,
        folder,
    })
}

/// `name` cut to at most `max` characters by its middle, as
/// `long-na…ame.md`, keeping its end, where the extension is.
pub fn shorten_middle(name: &str, max: usize) -> String {
    let chars: Vec<char> = name.chars().collect();
    if chars.len() <= max || max < 3 {
        return name.to_owned();
    }
    let tail = (max - 1) / 2;
    let head = max - 1 - tail;
    let mut out: String = chars[..head].iter().collect();
    out.push('…');
    out.extend(&chars[chars.len() - tail..]);
    out
}

/// `name` cut to at most `max` characters by its end.
fn shorten_end(name: &str, max: usize) -> String {
    if name.chars().count() <= max {
        return name.to_owned();
    }
    let mut out: String = name.chars().take(max - 1).collect();
    out.push('…');
    out
}

impl Mention {
    /// The chip's label: the name, and the folder's name after it.
    pub fn label(&self) -> (String, Option<String>) {
        (
            shorten_middle(&self.name, NAME_MAX),
            (self.parent.as_deref()).map(|p| shorten_end(p, PARENT_MAX)),
        )
    }

    /// What the chip's tooltip says.
    pub fn tip(&self, kind: Option<Kind>) -> String {
        match kind {
            Some(Kind::Missing) => format!("{} — not found", self.shown),
            _ => self.shown.clone(),
        }
    }

    fn icon(&self, kind: Option<Kind>) -> Icon {
        match kind {
            Some(Kind::Missing) => Icon::Warn,
            Some(Kind::Folder) => Icon::Folder,
            _ if self.folder => Icon::Folder,
            _ => Icon::File,
        }
    }
}

/// What a mentioned path is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Folder,
    Missing,
}

/// How long what a path is stays known before it is asked again.
const FRESH: Duration = Duration::from_secs(5);

/// What mentioned paths are, as last asked.
#[derive(Default)]
pub struct Kinds {
    known: HashMap<PathBuf, (Kind, Instant)>,
    asking: HashSet<PathBuf>,
    /// Bumped when an answer changes what a path is known to be.
    pub epoch: u64,
}

impl gpui::Global for Kinds {}

/// What `path` is, if known; asks again off the main thread when it
/// isn't, or was asked a while ago. Views that draw chips observe
/// [`Kinds`] to draw again with the answer.
pub fn kind(path: &Path, cx: &mut App) -> Option<Kind> {
    let (known, asking) = cx.try_global::<Kinds>().map_or((None, false), |k| {
        (k.known.get(path).copied(), k.asking.contains(path))
    });
    let stale = known.is_none_or(|(_, at)| at.elapsed() > FRESH);
    // Only a change to the global tells its observers.
    if stale && !asking {
        cx.default_global::<Kinds>().asking.insert(path.to_owned());
        let path = path.to_owned();
        cx.spawn(async move |cx| {
            let asked = path.clone();
            let kind = cx
                .background_executor()
                .spawn(async move {
                    match std::fs::metadata(&asked) {
                        Ok(m) if m.is_dir() => Kind::Folder,
                        Ok(_) => Kind::File,
                        Err(_) => Kind::Missing,
                    }
                })
                .await;
            cx.update(|cx| {
                let kinds = cx.default_global::<Kinds>();
                kinds.asking.remove(&path);
                let changed = kinds.known.get(&path).map(|k| k.0) != Some(kind);
                kinds.known.insert(path, (kind, Instant::now()));
                if changed {
                    kinds.epoch += 1;
                }
            });
        })
        .detach();
    }
    known.map(|(kind, _)| kind)
}

/// The epoch of what paths are known to be; see [`Kinds::epoch`].
pub fn kinds_epoch(cx: &App) -> u64 {
    cx.try_global::<Kinds>().map_or(0, |k| k.epoch)
}

/// What a mention's chip shows: an icon, a name, the name of where it
/// is, faint, and a tooltip. A missing target's chip is muted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Look {
    pub icon: Icon,
    pub name: String,
    pub parent: Option<String>,
    pub tip: String,
    pub missing: bool,
}

impl Look {
    /// It, with its tooltip saying how to open it in the editor, as a
    /// sent prompt's chip does.
    pub fn editable(mut self) -> Self {
        if !self.missing {
            let edit = super::file_links::EDIT_CLICK;
            self.tip = format!("{}\n{edit} to open in the editor", self.tip);
        }
        self
    }
}

impl Mention {
    /// How its chip shows, as what it is, `kind`, is known.
    pub fn look(&self, kind: Option<Kind>) -> Look {
        let (name, parent) = self.label();
        Look {
            icon: self.icon(kind),
            name,
            parent,
            tip: self.tip(kind),
            missing: kind == Some(Kind::Missing),
        }
    }
}

/// The colors of a chip: its icon's, its name's, its folder's, its
/// background and its border. A missing target's is muted, its icon
/// amber.
fn colors(missing: bool) -> [Hsla; 5] {
    if missing {
        return [
            style::wait().into(),
            style::muted().into(),
            style::faint().into(),
            style::mix(style::wait(), 0.06, style::panel2()).into(),
            style::mix(style::wait(), 0.22, style::border()).into(),
        ];
    }
    [
        style::accent().into(),
        style::text().into(),
        style::muted().into(),
        style::mix(style::accent(), 0.11, style::panel2()).into(),
        style::mix(style::accent(), 0.26, style::border()).into(),
    ]
}

/// A mention, the text at `range`, as a chip in the composer's editor.
pub fn editor_chip(range: Range<usize>, look: &Look) -> chasm_editor::Chip {
    let [icon, name_color, parent_color, background, border] = colors(look.missing);
    let mut label = vec![(SharedString::from(look.name.clone()), name_color)];
    label.extend(
        (look.parent.as_ref()).map(|p| (SharedString::from(format!(" {p}")), parent_color)),
    );
    chasm_editor::Chip {
        range,
        icon: Some(look.icon.path().into()),
        icon_color: icon,
        label,
        background,
        border: Some(border),
        tooltip: Some(look.tip.clone().into()),
        held: true,
    }
}

/// A mention as a sent prompt's segments: its name in a chip that goes
/// on around where it is, which `open` opens on a click, with `menu` on a
/// right-click.
pub fn segments(
    look: &Look,
    zoom: f32,
    open: inline_text::OpenLink,
    menu: Option<inline_text::LinkMenu>,
) -> Vec<Segment> {
    let [icon, name_color, parent_color, background, border] = colors(look.missing);
    let chip = inline_text::Chip {
        background,
        border: Some(border),
        radius: style::radius::R4,
        pad_x: px(4.5),
        pad_top: px(1.),
        pad_bottom: px(1.),
        icon: Some(inline_text::Icon {
            path: look.icon.path().into(),
            size: px(11.),
            gap: px(4.),
            color: Some(icon),
        }),
        joins_next: look.parent.is_some(),
    }
    .zoomed(zoom);
    let tip: SharedString = look.tip.clone().into();
    let link = Link::Action(std::rc::Rc::new(LinkAction {
        shift: false,
        target: tip.clone(),
        open,
        tooltip: Box::new(move |_, cx| crate::tooltip::text(tip.clone(), cx)),
        menu,
    }));
    let mut out = vec![Segment {
        text: look.name.clone().into(),
        color: Some(name_color),
        chip: Some(chip.clone()),
        link: Some(link.clone()),
        ..Segment::default()
    }];
    if let Some(parent) = &look.parent {
        out.push(Segment {
            text: format!(" {parent}").into(),
            color: Some(parent_color),
            chip: Some(inline_text::Chip {
                icon: None,
                joins_next: false,
                ..chip
            }),
            link: Some(link),
            ..Segment::default()
        });
    }
    out
}

/// Chips for paths, sessions, worktrees, git references and GitHub items in prompt `doc`, keyed by the
/// address of each plain text run. Paths resolve from `cwd` if known, and
/// `home`.
pub fn prompt_chips(
    doc: &markup::Document,
    cwd: Option<&Path>,
    home: Option<&Path>,
    zoom: f32,
    cx: &mut App,
) -> std::collections::HashMap<*const u8, Vec<Segment>> {
    use super::mentions::{self, Token};
    let mut runs = Vec::new();
    super::markdown::plain_runs(&doc.blocks, &mut runs);
    let mut out = std::collections::HashMap::new();
    for run in runs {
        let mut segments = Vec::new();
        let mut at = 0;
        for token in mentions::tokens(run) {
            let chip = match &token.kind {
                Token::Path(typed) => {
                    let resolved = resolve(typed, cwd.unwrap_or(Path::new("")), home);
                    // Without a folder to read it from, a relative mention
                    // names nothing.
                    let Some(m) =
                        resolved.filter(|m| m.path.is_absolute() || crate::paths::is_tilded(typed))
                    else {
                        continue;
                    };
                    // What a server has there isn't asked.
                    let here = home != Some(Path::new(crate::paths::SERVER_HOME));
                    let kind = here.then(|| kind(&m.path, cx)).flatten();
                    let path = m.path.clone();
                    let open: inline_text::OpenLink = Box::new(move |window, cx| {
                        let open = OpenMentioned {
                            path: path.clone(),
                            edit: window.modifiers().secondary(cx),
                        };
                        window.dispatch_action(Box::new(open), cx);
                    });
                    let path = m.path.clone();
                    let menu: inline_text::LinkMenu = Box::new(move |at, window, cx| {
                        let path = path.clone();
                        window.dispatch_action(Box::new(MentionMenu { path, at }), cx);
                    });
                    self::segments(&m.look(kind).editable(), zoom, open, Some(menu))
                }
                Token::Worktree(w) => super::worktree_mention::segments(w, zoom),
                Token::Git(r) => super::git_mention::segments(r, zoom),
                Token::Github(m) => super::github_mention::segments(m, zoom),
                Token::Session(id) => super::session_mention::segments(*id, zoom, cx),
                _ => continue,
            };
            segments.push(plain(&run[at..token.range.start]));
            segments.extend(chip);
            at = token.range.end;
        }
        if !segments.is_empty() {
            segments.push(plain(&run[at..]));
            segments.retain(|s| !s.text.is_empty());
            out.insert(run.as_ptr(), segments);
        }
    }
    out
}

fn plain(text: &str) -> Segment {
    Segment {
        text: SharedString::from(text.to_owned()),
        ..Segment::default()
    }
}

/// Asks the shell to open a path a prompt outside a chat mentions, as a
/// chat's link to it opens: a file in the changes panel's viewer, or with
/// `edit` in the editor; a folder in the file manager.
#[derive(Clone, Debug, PartialEq, Eq, gpui::Action)]
#[action(namespace = chat, no_json)]
pub struct OpenMentioned {
    pub path: PathBuf,
    pub edit: bool,
}

/// Asks the shell for the menu of a path a prompt outside a chat
/// mentions, at `at` in window coordinates.
#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = chat, no_json)]
pub struct MentionMenu {
    pub path: PathBuf,
    pub at: gpui::Point<gpui::Pixels>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::mentions::{Token, tokens};

    const HOME: &str = "/home/someone";

    fn resolved(text: &str) -> Vec<Mention> {
        let home = Path::new(HOME);
        tokens(text)
            .into_iter()
            .filter_map(|t| match t.kind {
                Token::Path(p) => resolve(&p, Path::new("/work/proj"), Some(home)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn quoted_mentions_with_spaces_resolve_to_their_name_and_folder() {
        let found = resolved(
            r#"read @"/home/someone/Library/Mobile Documents/Notes/Some note title.md" please"#,
        );
        assert_eq!(found.len(), 1);
        let m = &found[0];
        assert_eq!(m.name, "Some note title.md");
        assert_eq!(m.parent.as_deref(), Some("Notes"));
        assert_eq!(
            m.shown,
            "~/Library/Mobile Documents/Notes/Some note title.md"
        );
        assert!(!m.folder);
    }

    #[test]
    fn tilde_relative_and_folder_mentions_resolve() {
        let found = resolved(r#"@~/notes/a.md @src/main.rs @"docs/a b/" @~/x.txt"#);
        let names: Vec<_> = found
            .iter()
            .map(|m| {
                (
                    m.shown.replace('\\', "/"),
                    m.name.as_str(),
                    m.parent.as_deref(),
                    m.folder,
                )
            })
            .collect();
        assert_eq!(
            names,
            [
                ("~/notes/a.md".to_owned(), "a.md", Some("notes"), false),
                (
                    "/work/proj/src/main.rs".to_owned(),
                    "main.rs",
                    Some("src"),
                    false
                ),
                ("/work/proj/docs/a b".to_owned(), "a b", Some("docs"), true),
                ("~/x.txt".to_owned(), "x.txt", Some("~"), false),
            ]
        );
        assert_eq!(found[0].path, Path::new("/home/someone/notes/a.md"));
        // Without a home, `~` means nothing.
        assert_eq!(resolve("~/a", Path::new("/w"), None), None);
        assert_eq!(resolve("/", Path::new("/w"), None).unwrap().parent, None);
    }

    #[test]
    fn long_names_lose_their_middle_and_folders_their_end() {
        let m = Mention {
            path: PathBuf::from("/x"),
            shown: String::new(),
            name: "a very long file name that goes on and on.md".into(),
            parent: Some("a folder with a long name too".into()),
            folder: false,
        };
        let (name, parent) = m.label();
        assert_eq!(name.chars().count(), NAME_MAX);
        assert!(name.starts_with("a very long") && name.ends_with("on and on.md"));
        assert_eq!(parent.as_deref(), Some("a folder with a long na…"));
        assert_eq!(shorten_middle("short.md", 40), "short.md");
    }

    #[test]
    fn a_missing_path_says_so_in_its_tip() {
        let m = &resolved("@~/gone.md")[0];
        assert_eq!(m.tip(Some(Kind::Missing)), "~/gone.md — not found");
        assert_eq!(m.tip(None), "~/gone.md");
        assert_eq!(m.icon(Some(Kind::Missing)), Icon::Warn);
    }

    #[gpui::test]
    async fn what_a_path_is_is_asked_off_the_main_thread(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a b.md");
        std::fs::write(&file, "x").unwrap();
        let gone = dir.path().join("gone.md");
        cx.update(|cx| {
            assert_eq!(kind(&file, cx), None);
            assert_eq!(kind(&gone, cx), None);
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert_eq!(kind(&file, cx), Some(Kind::File));
            assert_eq!(kind(&gone, cx), Some(Kind::Missing));
            assert_eq!(kind(dir.path(), cx), None);
        });
        cx.run_until_parked();
        cx.update(|cx| assert_eq!(kind(dir.path(), cx), Some(Kind::Folder)));
    }
}
