//! A list to pick from, with a search field over it: the window chooser
//! (every worktree and its tabs, as tmux's choose-tree, of the profile
//! shown or, once its key is pressed again, of every profile), the project
//! switcher, which goes back to where the user was in a project, and the
//! project picker, which opens or resumes a project and can start a
//! new shell or agent there.
//!
//! The picker lists the registered projects and the repositories chasmd
//! finds under its project roots, the recently used first: by Chasm's own
//! use, else by the latest harness session in them. A registered
//! project's other worktrees are listed once something is typed. A typed
//! path to a directory is offered too, and ⇥ completes one.
//!
//! After the matches, typing offers to make a new project: a name no
//! listed project has, in each root of the profile shown, or a typed path.
//! An existing folder outside every repository is offered git, as chasmd
//! would set it up. A name or path that can't be one says why on its row.
//!
//! Two actions end the list: Open folder…, the system's folder dialog,
//! and, while nothing but Home is listed, Add project root…, the root
//! sheet. Then the list says why: no project roots, or roots that find
//! nothing, and offers what the harnesses' history suggests.
//!
//! The rows and their filtering don't need GPUI; the shell acts on what
//! is chosen.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use chasm_client::WorkspaceView;
use chasm_editor::{Editor, EditorEvent, EditorStyle};
use chasm_model::WindowId;
use chasm_protocol::{
    ActResult, Action, Created, FetchBody, FetchError, FetchId, FetchReq, ProjectId, ProjectKind,
    PullRequest, Repo, RepoRoot, RootStatus, Suggestions, WorktreeRef,
};
use chasm_ui::in_view::in_view;
use chasm_ui::reveal::Reveal;
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding,
    MouseButton, MouseDownEvent, Pixels, Point, SharedString, Subscription, Task, Window, actions,
    div, prelude::*,
};

use crate::icons::{Icon, status_icon};
use crate::root_sheet::{RootSheet, RootSheetEvent};
use crate::sidebar::{self, SidebarModel};
use crate::style;
use crate::style::{Pressable as _, Typed as _};
use crate::sync::{Fetched, SyncHub};
use crate::visits::Visits;
use crate::workspace;

actions!(
    chooser,
    [
        Next,
        Previous,
        Confirm,
        ConfirmOther,
        Dismiss,
        Complete,
        ToggleProfiles,
        NextMachine
    ]
);

/// The chooser's key context.
pub const KEY_CONTEXT: &str = "Chooser";

/// How tall a row's line is.
const ROW: f32 = 34.;

/// How tall a chooser's or the palette's list grows: half the window, and
/// on a tall one about fifteen rows, which keep the list a glance.
pub fn list_max_h(window: &Window) -> gpui::Pixels {
    let rows = style::r(560.).to_pixels(window.rem_size());
    (window.viewport_size().height * 0.5).min(rows)
}

/// After the editor's bindings, so these win in its search field.
pub fn init(cx: &mut App) {
    let field = format!("{KEY_CONTEXT} > Editor");
    for ctx in [Some(KEY_CONTEXT), Some(field.as_str())] {
        cx.bind_keys([
            KeyBinding::new("down", Next, ctx),
            KeyBinding::new("ctrl-n", Next, ctx),
            KeyBinding::new("up", Previous, ctx),
            KeyBinding::new("ctrl-p", Previous, ctx),
            KeyBinding::new("enter", Confirm, ctx),
            KeyBinding::new(chasm_editor::secondary!("enter"), ConfirmOther, ctx),
            KeyBinding::new("escape", Dismiss, ctx),
            KeyBinding::new("tab", Complete, ctx),
        ]);
    }
}

/// What a row leads to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// Shows the worktree: its active tab, or its offer of a new one.
    Worktree(WorktreeRef),
    /// Shows that tab of the worktree.
    Tab(WorktreeRef, WindowId),
    /// Goes back to where the user was in the project.
    Project(ProjectId),
    /// Opens a shell in a new tab of the worktree.
    NewShell(WorktreeRef),
    /// Opens a shell in the main worktree of the repository holding the
    /// path, registering it as a project first if it isn't one.
    OpenRepo(String),
    /// Makes a new project at the path, or with `init` sets git up in the
    /// folder there, then opens it.
    Create { path: String, init: bool },
    /// Says why nothing can be made there; it can't be picked.
    Unusable(String),
    /// Opens the folder the system's folder dialog chooses.
    OpenFolder,
    /// Opens a remote server's project picker (never `Add server…`).
    OpenRemoteProject(crate::hosts::ServerId),
    /// Copies a local Git repository from This Mac to the remote server.
    CopyFromLocal(crate::hosts::ServerId),
    /// Opens the root sheet.
    AddRoot,
    /// Adds the directory as a project root.
    AddSuggestedRoot(String),
}

impl Target {
    /// A row offering to make a project.
    pub fn makes(&self) -> bool {
        matches!(self, Self::Create { .. } | Self::Unusable(_))
    }

    /// One of the picker's actions, listed whatever is typed.
    pub fn is_action(&self) -> bool {
        matches!(
            self,
            Self::OpenFolder | Self::OpenRemoteProject(_) | Self::CopyFromLocal(_) | Self::AddRoot
        )
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    pub target: Target,
    /// What heads its rows: the project's name, or in the picker its
    /// section. Empty for none.
    pub project: String,
    /// A tab's mark: its most pressing agent's status, or none for a
    /// shell's.
    pub(crate) glyph: Option<(Icon, style::GlyphTone)>,
    /// A tab's pane count.
    pub panes: usize,
    /// The tab's number in its strip, for a tab.
    pub number: Option<usize>,
    /// The tab's name, or the worktree's branch.
    pub title: String,
    /// The project, and for a tab its worktree's branch.
    pub detail: String,
    pub path: String,
    /// What the window shows now.
    pub current: bool,
    /// A worktree's tab count, in the window chooser.
    pub tabs: Option<usize>,
    /// Said at its end in the picker: its live work, or when it was last
    /// used.
    pub tag: Option<String>,
    /// It has live work, which its tag says.
    pub live: bool,
    /// A worktree's pull request.
    pub pr: Option<PullRequest>,
    /// Listed only once something is typed.
    pub typed_only: bool,
    /// Said before its title, which is then a name: what picking it
    /// makes.
    pub verb: Option<&'static str>,
    /// In the window chooser of every profile, the profile of a project
    /// other than the profile shown's.
    pub profile: Option<String>,
    /// In the window chooser, how recently its project was used.
    project_use: Use,
    /// In the window chooser, how recently its worktree was used.
    worktree_use: Use,
}

/// How recently the user was in a project or worktree, the most recent
/// greatest: what orders the window chooser's equally good matches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Use {
    #[default]
    Unknown,
    /// Not known to be visited: when its latest agent or shell was active.
    Active(i64),
    /// When the user was last there.
    Visited(i64),
    /// The window shows it.
    Shown,
}

impl Use {
    fn new(shown: bool, visited: Option<i64>, active: Option<i64>) -> Self {
        match (shown, visited, active) {
            (true, ..) => Self::Shown,
            (_, Some(at), _) => Self::Visited(at),
            (_, None, Some(at)) => Self::Active(at),
            (_, None, None) => Self::Unknown,
        }
    }
}

/// Where the user is and was, for the window chooser's rows.
#[derive(Clone, Copy)]
pub struct Place<'a> {
    /// The profile shown's tabs.
    pub view: Option<&'a WorkspaceView>,
    /// The worktree shown.
    pub worktree: Option<&'a WorktreeRef>,
    /// The project shown, which an agent outside every worktree has too.
    pub project: Option<&'a ProjectId>,
    /// The profile shown's visits.
    pub visits: &'a Visits,
}

impl Default for Target {
    fn default() -> Self {
        Self::OpenRepo(String::new())
    }
}

/// Every listed worktree, each followed by its tabs in strip order. A
/// worktree with no tabs is listed too.
pub fn window_rows(model: &SidebarModel, place: Place<'_>) -> Vec<Row> {
    let mut rows = Vec::new();
    for project in &model.projects {
        project_window_rows(&mut rows, project, model, place, None);
    }
    rows
}

/// The window chooser's rows of every profile, `all` holding every
/// profile's: the projects of `shown`, and those of none, as
/// [`window_rows`] lists them, then each other profile's in config order,
/// their rows saying whose they are.
pub fn every_profile_rows(all: &SidebarModel, shown: &str, place: Place<'_>) -> Vec<Row> {
    let mut rows = Vec::new();
    let of = |p: &&sidebar::model::ProjectGroup| p.profile.as_deref().unwrap_or(shown).to_owned();
    for project in all.projects.iter().filter(|p| of(p) == shown) {
        project_window_rows(&mut rows, project, all, place, None);
    }
    for profile in all.profiles.iter().filter(|p| p.id != shown) {
        for project in all.projects.iter().filter(|p| of(p) == profile.id) {
            let whose = Some(profile.id.clone());
            project_window_rows(&mut rows, project, all, place, whose);
        }
    }
    // A project of a profile config no longer sets is listed last.
    let known = |id: &str| id == shown || all.profile(id).is_some();
    for project in all.projects.iter().filter(|p| !known(&of(p))) {
        project_window_rows(&mut rows, project, all, place, project.profile.clone());
    }
    rows
}

/// `project`'s worktrees, each followed by its tabs, `profile` the other
/// profile it is of.
fn project_window_rows(
    rows: &mut Vec<Row>,
    project: &sidebar::model::ProjectGroup,
    model: &SidebarModel,
    place: Place<'_>,
    profile: Option<String>,
) {
    // The visits are the profile shown's.
    let visit = (place.visits.get(&project.id)).filter(|_| profile.is_none());
    let used = Use::new(
        place.project == Some(&project.id),
        visit.map(|v| v.at_ms),
        project_use(model, project).0,
    );
    for group in &project.worktrees {
        let worktree = WorktreeRef {
            project: project.id.clone(),
            path: group.path.clone(),
        };
        let tabs = place
            .view
            .and_then(|v| v.layouts.get(&worktree))
            .map_or_else(Vec::new, |l| {
                workspace::tabs(l, model, |_| sidebar::Mark::default())
            });
        let here = place.worktree == Some(&worktree);
        let left = visit.filter(|v| v.worktree.as_ref() == Some(&group.path));
        let worktree_use = Use::new(here, left.map(|v| v.at_ms), group.used_ms());
        rows.push(Row {
            target: Target::Worktree(worktree.clone()),
            project: project.name.clone(),
            glyph: group
                .folder
                .then_some((Icon::Folder, style::GlyphTone::Faint)),
            panes: 0,
            number: None,
            title: group.label.clone(),
            detail: project.name.clone(),
            path: crate::paths::tilde(&group.path),
            current: here && tabs.is_empty(),
            tabs: Some(tabs.len()),
            pr: group.pr.clone(),
            profile: profile.clone(),
            project_use: used,
            worktree_use,
            ..Row::default()
        });
        for tab in tabs {
            rows.push(Row {
                target: Target::Tab(worktree.clone(), tab.id),
                project: project.name.clone(),
                glyph: tab
                    .agent
                    .as_ref()
                    .map(|a| sidebar::agent_glyph_tone(Some(a))),
                panes: tab.panes.len(),
                number: Some(tab.number),
                title: tab.name,
                detail: match group.folder {
                    true => format!("{} · {}", project.name, group.label),
                    false => format!("{} › {}", project.name, group.label),
                },
                path: crate::paths::tilde(&group.path),
                current: here && tab.active,
                tabs: None,
                profile: profile.clone(),
                project_use: used,
                worktree_use,
                ..Row::default()
            });
        }
    }
}

/// The project switcher's rows: the sidebar's projects in `focus`, the
/// most recently visited first, then the others in the sidebar's order,
/// then `current`, the one shown. Each says where switching to it goes,
/// what of it needs the user, and when the user was last there.
pub fn switch_rows(
    focus: &sidebar::focus::FocusModel,
    model: &SidebarModel,
    view: Option<&WorkspaceView>,
    visits: &Visits,
    current: Option<&ProjectId>,
    now_ms: i64,
) -> Vec<Row> {
    use crate::visits::{Resume, resume};
    let mut projects: Vec<_> = focus.projects.iter().collect();
    // Stable: the unvisited keep the sidebar's order.
    projects.sort_by_key(|p| {
        let id = &p.group.id;
        let at = visits.get(id).map(|v| v.at_ms);
        (Some(id) == current, std::cmp::Reverse(at))
    });
    projects
        .into_iter()
        .map(|p| {
            let group = p.group;
            let here = Some(&group.id) == current;
            let visit = visits.get(&group.id);
            let label = |path: &str| {
                let w = group.worktrees.iter().find(|w| w.path == path)?;
                (!w.main && !w.folder).then(|| w.label.clone())
            };
            let resumes = match resume(&group.id, visit, model, view) {
                Some(Resume::Show(s)) => {
                    // A pane's tab as its strip names it.
                    let tab = view.and_then(|v| {
                        let place = workspace::find(v, s)?;
                        let window = v.layouts.get(&place.worktree)?.window(place.window)?;
                        Some((workspace::tab_name(window, model), Some(place.worktree)))
                    });
                    let (name, at) = tab.unwrap_or_else(|| match s {
                        workspace::Selection::Agent(id) => match model.agent(id) {
                            Some(a) => (a.title.clone(), a.worktree.clone()),
                            None => (String::new(), None),
                        },
                        workspace::Selection::Terminal(id) => match model.shell(id) {
                            Some(t) => (t.name().to_owned(), Some(t.worktree.clone())),
                            None => (String::new(), None),
                        },
                    });
                    match at.and_then(|w| label(&w.path)) {
                        Some(branch) => format!("{branch} › {name}"),
                        None => name,
                    }
                }
                Some(Resume::Worktree(w)) => {
                    // A folder project's one worktree goes unnamed.
                    let branch = label(&w.path)
                        .or_else(|| (!group.kind.is_folder()).then(|| "main".to_owned()));
                    let tabs = view
                        .and_then(|v| v.layouts.get(&w))
                        .is_some_and(|l| !l.windows.is_empty());
                    match (branch, tabs) {
                        (Some(branch), true) => branch,
                        (Some(branch), false) => format!("{branch} · no tabs"),
                        (None, true) => String::new(),
                        (None, false) => "no tabs".to_owned(),
                    }
                }
                None => String::new(),
            };
            let attention = &p.attention;
            let mut said = Vec::new();
            if attention.needs_you > 0 {
                said.push(sidebar::needs_text(attention.needs_you));
            } else if attention.unread > 0 {
                said.push(format!("{} unread", attention.unread));
            }
            if let Some(v) = visit.filter(|_| !here) {
                said.push(match sidebar::ago(v.at_ms, now_ms) {
                    now if now == "now" => now,
                    ago => format!("{ago} ago"),
                });
            }
            let lead = attention.lead.and_then(|id| model.agent(id));
            let glyph = match lead {
                Some(a) => sidebar::agent_glyph_tone(Some(a)),
                None if group.kind.is_folder() => (Icon::Folder, style::GlyphTone::Faint),
                None => (Icon::Repo, style::GlyphTone::Faint),
            };
            Row {
                target: Target::Project(group.id.clone()),
                glyph: Some(glyph),
                title: group.name.clone(),
                detail: resumes,
                path: crate::paths::tilde(&group.root),
                current: here,
                tag: (!said.is_empty()).then(|| said.join(" · ")),
                ..Row::default()
            }
        })
        .collect()
}

/// A project or repository the picker lists.
struct Entry<'a> {
    name: String,
    path: String,
    kind: ProjectKind,
    group: Option<&'a sidebar::model::ProjectGroup>,
    /// The project root it is under.
    root: Option<String>,
    /// When Chasm last used it: its latest agent or shell.
    used_ms: Option<i64>,
    history: Option<chasm_protocol::RepoUse>,
    /// Its agents neither snoozed nor archived, and its live shells.
    live: usize,
}

impl Entry<'_> {
    fn recency(&self) -> Option<i64> {
        self.used_ms.max(self.history.as_ref().map(|h| h.at_ms))
    }

    fn tag(&self, now_ms: i64) -> Option<String> {
        if self.live > 0 {
            return Some(format!("{} live", self.live));
        }
        let when = |ms| match sidebar::ago(ms, now_ms) {
            now if now == "now" => now,
            ago => format!("{ago} ago"),
        };
        match (&self.history, self.used_ms) {
            (Some(h), used) if used.is_none_or(|u| h.at_ms > u) => Some(format!(
                "{} · {}",
                crate::harness::short_name(h.harness),
                when(h.at_ms)
            )),
            (_, used) => used.map(when),
        }
    }
}

fn project_use(model: &SidebarModel, group: &sidebar::model::ProjectGroup) -> (Option<i64>, usize) {
    let id = &group.id;
    let agents: Vec<_> = (group.worktrees.iter())
        .flat_map(|w| &w.agents)
        .chain(&group.loose)
        .chain(
            model
                .archived
                .iter()
                .filter(|a| a.project.as_ref() == Some(id)),
        )
        .collect();
    let shells: Vec<_> = model
        .shells()
        .filter(|s| s.worktree.project == *id)
        .collect();
    let used = agents
        .iter()
        .map(|a| a.last_activity_ms.max(a.created_ms))
        .chain(shells.iter().map(|s| s.created_ms))
        .max();
    let live = agents.iter().filter(|a| a.disposition.is_none()).count()
        + shells.iter().filter(|s| s.is_live()).count();
    (used, live)
}

/// The picker's rows for `query`: the recently used projects and
/// repositories, most recent first, then the rest under the root they
/// are in, by name. `repos` are chasmd's, once it answered: a registered
/// project it doesn't list, its root gone, is left out unless live, and
/// so is a repository of another `profile` than the one shown.
pub fn project_rows(
    model: &SidebarModel,
    repos: Option<&[Repo]>,
    profile: Option<&str>,
    query: &str,
    offers: &[Row],
    now_ms: i64,
) -> Vec<Row> {
    project_rows_for_host(model, repos, profile, query, offers, now_ms, false)
}

/// Like [`project_rows`], but when `remote` is `true`, never checks the local
/// filesystem (`typed_dir`) and never strips the local user's `$HOME` prefix.
pub fn project_rows_for_host(
    model: &SidebarModel,
    repos: Option<&[Repo]>,
    profile: Option<&str>,
    query: &str,
    offers: &[Row],
    now_ms: i64,
    remote: bool,
) -> Vec<Row> {
    let mut entries: Vec<Entry> = Vec::new();
    for group in &model.projects {
        let path = group
            .worktrees
            .iter()
            .find(|w| w.main)
            .map_or_else(|| group.root.clone(), |w| w.path.clone());
        let (used_ms, live) = project_use(model, group);
        let listed = repos.is_none_or(|repos| {
            repos
                .iter()
                .any(|r| r.project.as_ref() == Some(&group.id) || r.path == path)
        });
        if !listed && live == 0 {
            continue;
        }
        entries.push(Entry {
            name: group.name.clone(),
            path,
            kind: group.kind,
            group: Some(group),
            root: None,
            used_ms,
            history: None,
            live,
        });
    }
    let elsewhere = |repo: &Repo| {
        profile.is_some_and(|shown| repo.profile.as_deref().is_some_and(|p| p != shown))
    };
    for repo in repos.into_iter().flatten().filter(|r| !elsewhere(r)) {
        let known = entries.iter_mut().find(|e| {
            e.path == repo.path
                || e.group
                    .is_some_and(|g| repo.project.as_ref() == Some(&g.id))
        });
        if let Some(entry) = known {
            entry.root = repo.root.clone();
            entry.history = repo.last.clone();
            continue;
        }
        entries.push(Entry {
            name: repo.name.clone(),
            path: repo.path.clone(),
            kind: repo.kind,
            group: None,
            root: repo.root.clone(),
            used_ms: None,
            history: repo.last.clone(),
            live: 0,
        });
    }
    let (mut recent, mut rest): (Vec<Entry>, Vec<Entry>) = entries
        .into_iter()
        .partition(|e| e.live > 0 || e.recency().is_some());
    recent.sort_by_key(|e| (e.live == 0, std::cmp::Reverse(e.recency())));
    // Home, which every profile lists, ends them.
    let key = |e: &Entry| e.kind == ProjectKind::Home;
    rest.sort_by(|a, b| {
        (key(a), &a.root, a.name.to_lowercase(), &a.path).cmp(&(
            key(b),
            &b.root,
            b.name.to_lowercase(),
            &b.path,
        ))
    });
    let listed: Vec<String> = (recent.iter().chain(&rest))
        .map(|e| e.path.clone())
        .collect();
    let names: Vec<String> = (recent.iter().chain(&rest))
        .map(|e| e.name.to_lowercase())
        .collect();
    let show_path = |p: &str| {
        if remote {
            p.to_owned()
        } else {
            crate::paths::tilde(p)
        }
    };
    let mut rows = Vec::new();
    let sections =
        recent
            .into_iter()
            .map(|e| ("Recent".to_owned(), e))
            .chain(rest.into_iter().map(|e| {
                let section = e
                    .root
                    .as_deref()
                    .map_or_else(|| "Projects".to_owned(), |r| format!("In {}", show_path(r)));
                (section, e)
            }));
    for (section, entry) in sections {
        let main = entry.group.and_then(|g| {
            let w = g.worktrees.iter().find(|w| w.main)?;
            Some(WorktreeRef {
                project: g.id.clone(),
                path: w.path.clone(),
            })
        });
        // A folder project is named by its folder, and Home, before it
        // is used, says what it is.
        let folder = entry.kind.is_folder();
        let tag = entry.tag(now_ms).or_else(|| {
            (entry.kind == ProjectKind::Home).then(|| "folder · no worktrees".to_owned())
        });
        rows.push(Row {
            target: main.map_or_else(|| Target::OpenRepo(entry.path.clone()), Target::NewShell),
            project: section.clone(),
            glyph: Some((
                if folder { Icon::Folder } else { Icon::Repo },
                style::GlyphTone::Faint,
            )),
            title: entry.name.clone(),
            detail: entry.name.clone(),
            path: show_path(&entry.path),
            tag,
            live: entry.live > 0,
            ..Row::default()
        });
        for w in entry.group.iter().flat_map(|g| &g.worktrees) {
            if w.main {
                continue;
            }
            let group = entry.group.expect("a project's worktree");
            rows.push(Row {
                target: Target::NewShell(WorktreeRef {
                    project: group.id.clone(),
                    path: w.path.clone(),
                }),
                project: section.clone(),
                glyph: Some((Icon::Branch, style::GlyphTone::Faint)),
                title: w.label.clone(),
                detail: entry.name.clone(),
                path: show_path(&w.path),
                typed_only: true,
                pr: w.pr.clone(),
                ..Row::default()
            });
        }
    }
    // A directory listed already is found by its row. Remote hosts validate
    // paths via `FetchReq::ValidateCheckout`, never local `std::fs`.
    if !remote
        && let Some(dir) = typed_dir(query)
        && !listed.contains(&dir)
    {
        rows.push(Row {
            target: Target::OpenRepo(dir.clone()),
            glyph: Some((Icon::Folder, style::GlyphTone::Faint)),
            title: crate::paths::tilde(&dir),
            // Matches what was typed, however it was written.
            detail: query.trim().to_owned(),
            tag: Some("use this path".into()),
            ..Row::default()
        });
    }
    // A project's own name opens it rather than offering another.
    let query = query.trim();
    let named = !path_query(query) && names.contains(&query.to_lowercase());
    if !named {
        rows.extend(offers.iter().cloned());
    }
    rows
}

/// Where the picker makes a new project by its name: the shown profile's
/// roots alone, as another's are reached by switching to it.
fn offer_roots(roots: &[RepoRoot], profile: Option<&str>) -> Vec<PathBuf> {
    (roots.iter())
        .filter(|r| profile.is_none_or(|shown| r.profile.as_deref() == Some(shown)))
        .map(|r| PathBuf::from(&r.path))
        .collect()
}

/// What typing `query` offers to make, after every match: for a path,
/// what can be made there; for a name, each of `roots` with an existing
/// folder of that name that git can be set up in, then each it can be
/// created in, then each that says why it can't, as one that isn't there.
/// Several words, or a name with a `/`, are a search; so is `~name`,
/// another user's home in a shell. It reads the file system, so it runs
/// off the UI thread.
fn offers(query: &str, roots: &[PathBuf], home: Option<&Path>) -> Vec<Row> {
    use chasm_core::new_project::{Check, check, name_problem};
    let query = query.trim();
    let row = |path: &Path, check: Check| {
        let name = path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let at = crate::paths::tilde(&path.to_string_lossy());
        let (target, verb, title, path, tag) = match check {
            Check::Create => (
                Target::Create {
                    path: path.to_string_lossy().into(),
                    init: false,
                },
                "Create",
                name,
                at,
                "new git repository",
            ),
            Check::Init => (
                Target::Create {
                    path: path.to_string_lossy().into(),
                    init: true,
                },
                "Set up git in",
                name,
                at,
                "git init · its files stay untracked",
            ),
            Check::Unusable(why) => (Target::Unusable(why.clone()), "Can't create", at, why, ""),
            Check::Repository | Check::Declined(_) => return None,
        };
        let unusable = matches!(target, Target::Unusable(_));
        Some(Row {
            target,
            glyph: Some(match unusable {
                true => (Icon::Warn, style::GlyphTone::Fail),
                false => (Icon::Plus, style::GlyphTone::Accent),
            }),
            verb: Some(verb),
            detail: query.to_owned(),
            title,
            path,
            tag: (!tag.is_empty()).then(|| tag.to_owned()),
            ..Row::default()
        })
    };
    if query.is_empty() || (query.starts_with('~') && !crate::paths::is_tilded(query)) {
        return Vec::new();
    }
    if path_query(query) {
        let Some(path) = crate::paths::expand_tilde(query, home) else {
            return Vec::new();
        };
        let path = chasm_core::new_project::normalize(&path);
        return row(&path, check(&path, home)).into_iter().collect();
    }
    if query.contains(char::is_whitespace) || query.contains(std::path::is_separator) {
        return Vec::new();
    }
    if let Some(why) = name_problem(query) {
        return row(Path::new(query), Check::Unusable(why))
            .into_iter()
            .collect();
    }
    if roots.is_empty() {
        let why = "add a project root to make projects by name, or type a path";
        return row(Path::new(query), Check::Unusable(why.into()))
            .into_iter()
            .collect();
    }
    let mut checks: Vec<(PathBuf, Check)> = (roots.iter())
        .map(|root| {
            let path = root.join(query);
            let found = check(&path, home);
            (path, found)
        })
        .collect();
    // Setting git up in a folder that is there comes before making one,
    // and both before a root that says why it can't.
    checks.sort_by_key(|(_, c)| match c {
        Check::Init => 0,
        Check::Unusable(_) => 2,
        _ => 1,
    });
    (checks.into_iter())
        .filter_map(|(path, check)| row(&path, check))
        .collect()
}

/// Whether `rows`, the picker's for no query, list nothing but Home.
fn only_home(rows: &[Row]) -> bool {
    (rows.iter())
        .filter(|r| !r.typed_only && !r.target.makes() && !r.target.is_action())
        .all(|r| r.path == "~")
}

/// The roots the profile shown lists the repositories of: with several
/// profiles, its own and those no profile's roots decide.
fn shown_roots<'a>(roots: &'a [RepoRoot], profile: Option<&str>) -> Vec<&'a RepoRoot> {
    (roots.iter())
        .filter(|r| profile.is_none_or(|shown| r.profile.as_deref().is_none_or(|p| p == shown)))
        .collect()
}

/// What heads the picker while it lists nothing but Home, and why: its
/// title and text.
pub fn explain(roots: &[RepoRoot], profile: Option<(&str, &str)>) -> (&'static str, String) {
    const WHAT: &str =
        "Open a folder, or add a project root: a folder whose Git repositories Chasm lists here.";
    let roots = shown_roots(roots, profile.map(|(id, _)| id));
    let at = |r: &RepoRoot| crate::paths::tilde(&r.path);
    match roots.as_slice() {
        [] => match profile {
            Some((_, label)) => (
                "No projects yet",
                format!("The {label} profile has no project roots. {WHAT}"),
            ),
            None => ("No projects yet", WHAT.to_owned()),
        },
        [root] => (
            "No projects found",
            match &root.status {
                RootStatus::Scanned { .. } => format!(
                    "Your project root {} has no Git repositories directly inside it.",
                    at(root)
                ),
                RootStatus::Missing {} => format!("Your project root {} doesn't exist.", at(root)),
                RootStatus::Unreadable { message } => {
                    format!("Couldn't read {}: {message}.", at(root))
                }
            },
        ),
        several => {
            let named: Vec<String> = (several.iter())
                .map(|r| match &r.status {
                    RootStatus::Scanned { .. } => at(r),
                    RootStatus::Missing {} => format!("{} (missing)", at(r)),
                    RootStatus::Unreadable { .. } => format!("{} (can't be read)", at(r)),
                })
                .collect();
            let (last, rest) = named.split_last().expect("several");
            (
                "No projects found",
                format!(
                    "Your project roots are {} and {last}. None has any Git repositories yet.",
                    rest.join(", ")
                ),
            )
        }
    }
}

/// What says, under a list that has projects, which roots couldn't be
/// scanned.
fn root_trouble(roots: &[RepoRoot], profile: Option<&str>) -> Option<String> {
    let said: Vec<String> = (shown_roots(roots, profile).into_iter())
        .filter_map(|r| {
            let at = crate::paths::tilde(&r.path);
            match &r.status {
                RootStatus::Scanned { .. } => None,
                RootStatus::Missing {} => Some(format!("{at} doesn't exist")),
                RootStatus::Unreadable { .. } => Some(format!("{at} couldn't be read")),
            }
        })
        .collect();
    (!said.is_empty()).then(|| said.join(" · "))
}

/// The rows before the picker's list while it lists nothing but Home:
/// what the history and the common folders suggest.
fn suggested_rows(suggestions: &Suggestions, profile: Option<&str>, now_ms: i64) -> Vec<Row> {
    let elsewhere =
        |r: &Repo| profile.is_some_and(|shown| r.profile.as_deref().is_some_and(|p| p != shown));
    let repos = (suggestions.repos.iter())
        .filter(|r| !elsewhere(r))
        .map(|repo| {
            let entry = Entry {
                name: repo.name.clone(),
                path: repo.path.clone(),
                kind: repo.kind,
                group: None,
                root: None,
                used_ms: None,
                history: repo.last.clone(),
                live: 0,
            };
            Row {
                target: Target::OpenRepo(repo.path.clone()),
                project: "From your agent sessions".into(),
                glyph: Some((Icon::Repo, style::GlyphTone::Faint)),
                title: repo.name.clone(),
                detail: repo.name.clone(),
                path: crate::paths::tilde(&repo.path),
                tag: entry.tag(now_ms),
                ..Row::default()
            }
        });
    let roots = suggestions.roots.iter().map(|root| {
        let n = root.repos.len();
        Row {
            target: Target::AddSuggestedRoot(root.path.clone()),
            project: "Suggested project roots".into(),
            glyph: Some((Icon::Folder, style::GlyphTone::Accent)),
            title: crate::paths::tilde(&root.path),
            detail: root.repos.join(" "),
            path: format!(
                "{}: {}",
                crate::root_sheet::repositories(n),
                crate::root_sheet::some_names(&root.repos)
            ),
            tag: Some("add as project root".into()),
            ..Row::default()
        }
    });
    repos.chain(roots).collect()
}

/// The picker's top actions (`Open folder…`, `Add project root…`) and bottom
/// `More` actions (`Open project on <host>…`).
///
/// `Add server…` lives strictly in Settings → Servers and the command palette.
pub(crate) fn action_rows_split(
    remote: bool,
    only_home: bool,
    remote_servers: &[(crate::hosts::ServerId, String)],
) -> (Vec<Row>, Vec<Row>) {
    let row = |project: &str, target, glyph, title: String, path: String| Row {
        target,
        project: project.to_owned(),
        glyph: Some((glyph, style::GlyphTone::Faint)),
        title,
        path,
        ..Row::default()
    };
    let mut top = Vec::new();
    let mut more = Vec::new();
    if !remote {
        top.push(row(
            "",
            Target::OpenFolder,
            Icon::Folder,
            "Open folder…".into(),
            "Open a repository or any folder".into(),
        ));
        if only_home {
            top.push(row(
                "",
                Target::AddRoot,
                Icon::Plus,
                "Add project root…".into(),
                "Find the Git repositories inside a folder".into(),
            ));
        }
        for (server_id, name) in remote_servers {
            more.push(row(
                "More",
                Target::OpenRemoteProject(server_id.clone()),
                Icon::Server,
                format!("Open project on {name}…"),
                format!("Browse folders on {name}"),
            ));
        }
    }
    (top, more)
}

#[cfg(test)]
pub(crate) fn action_rows_for(
    remote: bool,
    only_home: bool,
    remote_servers: &[(crate::hosts::ServerId, String)],
) -> Vec<Row> {
    let (mut top, more) = action_rows_split(remote, only_home, remote_servers);
    top.extend(more);
    top
}

/// Separate action row in a remote server's project picker offering to copy a
/// local Git repository from This Mac. Never assumes the active chat project
/// and never adds `Add server…`.
pub(crate) fn remote_copy_action(server_id: crate::hosts::ServerId, host_name: &str) -> Row {
    Row {
        target: Target::CopyFromLocal(server_id),
        project: "More".to_owned(),
        glyph: Some((Icon::Laptop, style::GlyphTone::Faint)),
        title: format!("Copy from {}…", crate::hosts::local_name_in_text()),
        path: format!("Choose a local Git repository to copy to {host_name}"),
        ..Row::default()
    }
}

/// Parent directory queried on a remote host for `BrowseDirectory`.
fn remote_query_dir(trimmed: &str) -> &str {
    if trimmed.ends_with('/') {
        if trimmed.len() > 1 {
            trimmed.trim_end_matches('/')
        } else {
            "/"
        }
    } else {
        match trimmed.rsplit_once('/') {
            Some(("", _)) => "/",
            Some((parent, _)) => parent,
            None => "/",
        }
    }
}

/// Cached outcome of a single remote `BrowseDirectory` request, keyed by the
/// **requested** directory so errors and symlinked canonical paths never loop.
struct RemoteBrowseCache {
    requested: String,
    result: Result<(String, Option<String>, Vec<chasm_protocol::DirectoryEntry>), String>,
}

/// What the server says of the path typed, or until it answers, what its
/// earlier answers tell of it, so the rows hold still as the user types:
/// a name its folder's listing lacks is missing, as is one typed beside
/// or under a missing path. A listing leaves out hidden folders.
fn remote_expected(
    query: &str,
    validated: Option<&(String, chasm_protocol::CheckoutValidation)>,
    browsed: Option<&(String, Option<String>, Vec<chasm_protocol::DirectoryEntry>)>,
) -> Option<(String, chasm_protocol::CheckoutValidation)> {
    use chasm_protocol::CheckoutValidation::{self, Missing};
    let query = query.trim();
    if let Some(answer) = validated.filter(|(path, _)| path == query) {
        return Some(answer.clone());
    }
    // A folder is the same one with a slash after it.
    if let Some((path, answer @ CheckoutValidation::Valid { .. })) = validated
        && path.trim_end_matches('/') == query.trim_end_matches('/')
    {
        return Some((query.to_owned(), answer.clone()));
    }
    let (_, name) = query.rsplit_once('/')?;
    let dir = remote_query_dir(query);
    let listing = browsed
        .filter(|(listed, ..)| listed.trim_end_matches('/') == dir.trim_end_matches('/'))
        .filter(|_| !name.is_empty() && !name.starts_with('.'));
    let missing = match listing {
        Some((_, _, entries)) => entries.iter().all(|e| e.name != name),
        None => validated.is_some_and(|(path, answer)| {
            let under = query
                .strip_prefix(path.trim_end_matches('/'))
                .is_some_and(|rest| rest.starts_with('/'));
            let beside = !name.is_empty() && remote_query_dir(path) == dir;
            matches!(answer, Missing {}) && (under || beside)
        }),
    };
    missing.then(|| (query.to_owned(), Missing {}))
}

/// Builds remote browse/validation rows from server-returned entries and
/// checkout validation without touching the local filesystem.
pub(crate) fn remote_path_rows(
    host_name: &str,
    query: &str,
    validated: Option<&(String, chasm_protocol::CheckoutValidation)>,
    browsed: Option<&(String, Option<String>, Vec<chasm_protocol::DirectoryEntry>)>,
) -> Vec<Row> {
    use chasm_protocol::CheckoutValidation;
    let query = query.trim();
    if !query.starts_with('/') {
        return Vec::new();
    }
    let mut rows = Vec::new();
    let mut validated_valid_path: Option<String> = None;
    let mut create = None;
    if let Some((path, result)) = validated
        && path == query
    {
        match result {
            CheckoutValidation::Valid {
                path, kind, branch, ..
            } => {
                let tag = match (kind, branch.as_deref()) {
                    (ProjectKind::Git, Some(branch)) => format!("{branch} on {host_name}"),
                    (ProjectKind::Git, None) => format!("git repo on {host_name}"),
                    _ => format!("folder on {host_name}"),
                };
                let trimmed = path.trim_end_matches('/');
                let title = if trimmed.is_empty() {
                    path.clone()
                } else {
                    crate::paths::basename(trimmed).to_owned()
                };
                validated_valid_path = Some(trimmed.to_owned());
                rows.push(Row {
                    target: Target::OpenRepo(path.clone()),
                    project: host_name.to_owned(),
                    glyph: Some((
                        if *kind == ProjectKind::Git {
                            Icon::Repo
                        } else {
                            Icon::Folder
                        },
                        style::GlyphTone::Accent,
                    )),
                    title,
                    detail: path.clone(),
                    path: path.clone(),
                    tag: Some(tag),
                    ..Row::default()
                });
            }
            CheckoutValidation::Missing {} => {
                create = remote_create_row(host_name, path, browsed);
                if create.is_none() {
                    rows.push(Row {
                        target: Target::Unusable(format!("{path} does not exist on {host_name}")),
                        project: host_name.to_owned(),
                        glyph: Some((Icon::Warn, style::GlyphTone::Fail)),
                        title: path.clone(),
                        path: format!("Not found on {host_name}"),
                        ..Row::default()
                    });
                }
            }
            CheckoutValidation::NotDirectory {} => rows.push(Row {
                target: Target::Unusable(format!("{path} is not a directory on {host_name}")),
                project: host_name.to_owned(),
                glyph: Some((Icon::Warn, style::GlyphTone::Fail)),
                title: path.clone(),
                path: format!("Not a directory on {host_name}"),
                ..Row::default()
            }),
            CheckoutValidation::Unreadable { message } => rows.push(Row {
                target: Target::Unusable(message.clone()),
                project: host_name.to_owned(),
                glyph: Some((Icon::Warn, style::GlyphTone::Fail)),
                title: path.clone(),
                path: message.clone(),
                ..Row::default()
            }),
            CheckoutValidation::Invalid { message } => rows.push(Row {
                target: Target::Unusable(message.clone()),
                project: host_name.to_owned(),
                glyph: Some((Icon::Warn, style::GlyphTone::Fail)),
                title: path.clone(),
                path: message.clone(),
                ..Row::default()
            }),
        }
    }
    if let Some((dir, _parent, entries)) = browsed {
        let target_dir = remote_query_dir(query);
        if dir.trim_end_matches('/') == target_dir.trim_end_matches('/') {
            let prefix = query.rsplit_once('/').map_or("", |(_, tail)| tail);
            for entry in entries {
                if !prefix.is_empty() && !query.ends_with('/') && !entry.name.starts_with(prefix) {
                    continue;
                }
                if validated_valid_path
                    .as_deref()
                    .is_some_and(|valid| entry.path.trim_end_matches('/') == valid)
                {
                    continue;
                }
                rows.push(remote_folder_row(host_name, dir, entry));
            }
        }
    }
    // After the folders it could be the start of, so Enter on a half-typed
    // name opens the match.
    rows.extend(create);
    rows
}

/// A folder the server listed in `dir`.
fn remote_folder_row(host_name: &str, dir: &str, entry: &chasm_protocol::DirectoryEntry) -> Row {
    Row {
        target: Target::OpenRepo(entry.path.clone()),
        project: format!("In {dir}"),
        glyph: Some((Icon::Folder, style::GlyphTone::Faint)),
        title: entry.name.clone(),
        detail: entry.path.clone(),
        path: entry.path.clone(),
        tag: Some(format!("on {host_name}")),
        ..Row::default()
    }
}

/// Offers to make a project at `path`, which the server says is missing,
/// or says why its name can't be one. `None` unless the server listed the
/// folder it would go in; its chasmd checks the rest before making it.
fn remote_create_row(
    host_name: &str,
    path: &str,
    browsed: Option<&(String, Option<String>, Vec<chasm_protocol::DirectoryEntry>)>,
) -> Option<Row> {
    let (_, name) = path.rsplit_once('/').filter(|(_, n)| !n.is_empty())?;
    let (dir, ..) = browsed?;
    if dir.trim_end_matches('/') != remote_query_dir(path).trim_end_matches('/') {
        return None;
    }
    let row = Row {
        project: host_name.to_owned(),
        detail: path.to_owned(),
        ..Row::default()
    };
    Some(match chasm_core::new_project::name_problem(name) {
        Some(why) => Row {
            target: Target::Unusable(why.clone()),
            glyph: Some((Icon::Warn, style::GlyphTone::Fail)),
            verb: Some("Can't create"),
            title: path.to_owned(),
            path: why,
            ..row
        },
        None => Row {
            target: Target::Create {
                path: path.to_owned(),
                init: false,
            },
            glyph: Some((Icon::Plus, style::GlyphTone::Accent)),
            verb: Some("Create"),
            title: name.to_owned(),
            path: path.to_owned(),
            tag: Some(format!("new git repository on {host_name}")),
            ..row
        },
    })
}

fn remote_complete_from_entries(
    query: &str,
    browsed: Option<&(String, Option<String>, Vec<chasm_protocol::DirectoryEntry>)>,
) -> Option<String> {
    let query = query.trim_start();
    if !query.starts_with('/') {
        return None;
    }
    let (parent, prefix) = query.rsplit_once('/')?;
    let parent_dir = if parent.is_empty() { "/" } else { parent };
    let (dir, _, entries) = browsed?;
    if dir.trim_end_matches('/') != parent_dir.trim_end_matches('/') {
        return None;
    }
    let mut names: Vec<&str> = entries
        .iter()
        .map(|e| e.name.as_str())
        .filter(|n| n.starts_with(prefix))
        .collect();
    names.sort_unstable();
    let first = *names.first()?;
    let shared = names.iter().fold(first.len(), |n, name| {
        first
            .char_indices()
            .zip(name.chars())
            .take_while(|((_, a), b)| a == b)
            .last()
            .map_or(0, |((i, a), _)| i + a.len_utf8())
            .min(n)
    });
    let base = if parent.is_empty() { "/" } else { parent };
    let sep = if base.ends_with('/') { "" } else { "/" };
    let mut done = format!("{base}{sep}{}", &first[..shared]);
    if names.len() == 1 {
        done.push('/');
    }
    (done != query).then_some(done)
}

/// The picker's rows for `query`, with what it offers to make checked at
/// once, as the picker has them once the check is done.
#[cfg(test)]
fn checked_rows(
    model: &SidebarModel,
    repos: Option<&[Repo]>,
    roots: &[RepoRoot],
    profile: Option<&str>,
    query: &str,
) -> Vec<Row> {
    let home = crate::paths::home_dir();
    let offers = offers(query, &offer_roots(roots, profile), home.as_deref());
    project_rows(model, repos, profile, query, &offers, 0)
}

/// `path` with a leading `~` for the home directory; as typed without one.
fn expand(path: &str) -> PathBuf {
    crate::paths::expand_tilde(path, crate::paths::home_dir().as_deref())
        .unwrap_or_else(|| PathBuf::from(path))
}

fn path_query(query: &str) -> bool {
    query.starts_with('~') || Path::new(query).is_absolute()
}

/// The directory a query names, if it is a path to one.
fn typed_dir(query: &str) -> Option<String> {
    let query = query.trim();
    if !path_query(query) {
        return None;
    }
    let dir = expand(query);
    if !dir.is_dir() {
        return None;
    }
    #[cfg(windows)]
    let dir = chasm_core::new_project::normalize(&dir);
    Some(crate::paths::trim_dir(&dir.to_string_lossy()).to_owned())
}

/// A typed path completed: its last component extended to what every
/// directory in its parent starting with it shares, and a `/` after one
/// that only one does. `None` when nothing completes it further.
pub fn complete_path(query: &str) -> Option<String> {
    let query = query.trim_start();
    if !path_query(query) {
        return None;
    }
    let (parent, prefix) = match query.rfind(std::path::is_separator) {
        Some(at) => query.split_at(at + 1),
        // `~` alone; `~name` is a search.
        None if query == "~" => return Some(format!("{query}/")),
        None => return None,
    };
    let mut names: Vec<String> = std::fs::read_dir(expand(parent))
        .ok()?
        .filter_map(Result::ok)
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(prefix) && (prefix.starts_with('.') || !n.starts_with('.')))
        .collect();
    names.sort();
    let first = names.first()?;
    let shared = names.iter().fold(first.len(), |n, name| {
        first
            .char_indices()
            .zip(name.chars())
            .take_while(|((_, a), b)| a == b)
            .last()
            .map_or(0, |((i, a), _)| i + a.len_utf8())
            .min(n)
    });
    let mut done = format!("{parent}{}", &first[..shared]);
    if names.len() == 1 {
        done.push(parent.chars().next_back().unwrap_or('/'));
    }
    (done != query).then_some(done)
}

/// `query`, a typed path, completed to `dir` and a separator, if `dir` is
/// further along it. What was typed stays as it is, a leading `~` too.
fn complete_to(query: &str, dir: &str, home: Option<&Path>) -> Option<String> {
    let query = query.trim_start();
    let typed = match (query.strip_prefix('~'), home) {
        (Some(rest), Some(home)) if rest.starts_with(std::path::is_separator) => {
            format!("{}{rest}", crate::paths::trim_dir(&home.to_string_lossy()))
        }
        _ => query.to_owned(),
    };
    let separator = typed.chars().rfind(|&c| std::path::is_separator(c))?;
    let rest = dir.strip_prefix(&typed).filter(|rest| !rest.is_empty())?;
    Some(format!("{query}{rest}{separator}"))
}

/// The rows that match `query`, by index, in order: each of its words is
/// somewhere in a row's project, branch, tab name or path, in any case.
pub fn filter(rows: &[Row], query: &str) -> Vec<usize> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    rows.iter()
        .enumerate()
        .filter(|(_, row)| !(row.typed_only && words.is_empty()))
        .filter(|(_, row)| {
            let text = format!("{} {} {}", row.detail, row.title, row.path).to_lowercase();
            row.target.is_action() || words.iter().all(|w| text.contains(w.as_str()))
        })
        .map(|(ix, _)| ix)
        .collect()
}

/// A row the window chooser lists under a query, with the characters it
/// matched, by index, in its title and path, and in its project's name,
/// which its group's heading shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hit {
    pub row: usize,
    pub title: Vec<usize>,
    pub path: Vec<usize>,
    pub project: Vec<usize>,
    /// A worktree listed only as the place of its tabs that match.
    pub context: bool,
}

/// The window chooser's rows that match `query`, kept under their
/// projects, and which of them matches best, by its place in the list.
///
/// Each word of the query must match a row's title, its project's name,
/// or its path, as a run of characters or as the initials of its words,
/// or else scattered: scattered matches are listed only when nothing
/// matches better. A tab matches by its worktree's branch too. A match
/// that starts a word, or is the whole text, beats one inside a word; a
/// title beats a project's name, which beats a path.
///
/// The projects with a match are listed, best first, each with its
/// worktrees that match or have a tab that does, best first, then those
/// tabs in strip order. Of equally good matches, the profile shown's
/// projects come first, then the most recently used project or worktree,
/// then the rows' order. A worktree listed only for its tabs is
/// [`Hit::context`]. Nothing typed lists every row, in order.
pub fn group(rows: &[Row], query: &str) -> (Vec<Hit>, usize) {
    use chasm_core::fuzzy::{Fit, STEP, find};
    let words: Vec<&str> = query.split_whitespace().collect();
    if words.is_empty() {
        let hits = (0..rows.len()).map(|row| Hit {
            row,
            ..Hit::default()
        });
        return (hits.collect(), 0);
    }
    /// What a row's match ranks by: the weakest word's fit, then where
    /// the words matched, then how well.
    type Key = (Fit, i32, i32);
    // A heading marks its project's name wherever a word is in it.
    let in_project = |name: &str| {
        let mut at: Vec<usize> = (words.iter())
            .filter_map(|w| find(w, name).filter(|f| f.fit > Fit::Scattered))
            .flat_map(|f| f.at)
            .collect();
        at.sort_unstable();
        at.dedup();
        at
    };
    // Each row's worktree row: its own, or the one listing its tabs.
    let mut place = vec![0; rows.len()];
    for (ix, row) in rows.iter().enumerate() {
        place[ix] = match row.target {
            Target::Tab(..) if ix > 0 => place[ix - 1],
            _ => ix,
        };
    }
    let matched: Vec<Option<(Key, Hit)>> = (rows.iter().enumerate())
        .map(|(ix, row)| {
            let mut hit = Hit {
                row: ix,
                ..Hit::default()
            };
            let mut key: Key = (Fit::Whole, 0, 0);
            for word in &words {
                let typed = crate::paths::tilde(word);
                let typed = chasm_core::os::path_key(Path::new(&typed));
                let row_path = chasm_core::os::path_key(Path::new(&row.path));
                let typed = typed.trim_end_matches(std::path::is_separator);
                let branch = (place[ix] != ix).then(|| rows[place[ix]].title.as_str());
                // By weight: the title, the project, a tab's branch, the
                // path, which only a run matches.
                let fields = [
                    (3, Some(row.title.as_str()), word.to_owned()),
                    (2, Some(row.project.as_str()), word.to_owned()),
                    (1, branch, word.to_owned()),
                    (0, Some(row_path.as_ref()), typed),
                ];
                let (weight, found) = (fields.into_iter())
                    .filter_map(|(weight, text, word)| {
                        let found = find(word, text?)?;
                        (weight > 0 || found.fit >= Fit::Inside).then_some((weight, found))
                    })
                    .max_by_key(|(weight, f)| (f.fit, *weight, f.score))?;
                key = (key.0.min(found.fit), key.1 + weight, key.2 + found.score);
                // The title is marked wherever the word runs in it, though
                // the path matched better.
                match weight {
                    3 => hit.title.extend(found.at),
                    0 => hit.path.extend(found.at),
                    _ => {}
                }
                if weight != 3
                    && let Some(f) = find(word, &row.title).filter(|f| f.fit >= Fit::Inside)
                {
                    hit.title.extend(f.at);
                }
            }
            hit.project = in_project(&row.project);
            for at in [&mut hit.title, &mut hit.path] {
                at.sort_unstable();
                at.dedup();
            }
            Some((key, hit))
        })
        .collect();
    // Scattered matches only when nothing matches better.
    let strong = matched.iter().flatten().any(|(k, _)| k.0 > Fit::Scattered);
    let key = |ix: usize| {
        matched[ix]
            .as_ref()
            .filter(|(k, _)| !strong || k.0 > Fit::Scattered)
            .map(|(k, _)| (k.0, k.1, k.2.div_euclid(STEP)))
    };
    // Projects, by their worktrees, by their rows, in the rows' order.
    let mut projects: Vec<Vec<Vec<usize>>> = Vec::new();
    for (ix, row) in rows.iter().enumerate() {
        let same =
            ix > 0 && rows[ix - 1].project == row.project && rows[ix - 1].profile == row.profile;
        if !same {
            projects.push(Vec::new());
        }
        let project = projects.last_mut().expect("pushed");
        match place[ix] == ix {
            true => project.push(vec![ix]),
            false => match project.last_mut() {
                Some(worktree) => worktree.push(ix),
                None => project.push(vec![ix]),
            },
        }
    }
    let best = |ixs: &[usize]| ixs.iter().filter_map(|ix| key(*ix)).max();
    /// A worktree's rows that match, by its best.
    type Ranked<'a> = Vec<(Key, &'a Vec<usize>)>;
    let mut ranked: Vec<(Key, Ranked)> = projects
        .iter()
        .filter_map(|project| {
            let mut worktrees: Vec<(Key, &Vec<usize>)> = (project.iter())
                .filter_map(|w| Some((best(w)?, w)))
                .collect();
            // Stable: what still ties keeps the rows' order.
            worktrees.sort_by_key(|(k, w)| std::cmp::Reverse((*k, rows[w[0]].worktree_use)));
            Some((worktrees.first()?.0, worktrees))
        })
        .collect();
    ranked.sort_by_key(|(k, worktrees)| {
        let row = &rows[worktrees[0].1[0]];
        std::cmp::Reverse((*k, row.profile.is_none(), row.project_use))
    });
    let mut hits = Vec::new();
    let mut top: Option<(Key, usize)> = None;
    for (_, worktrees) in ranked {
        for (_, rows_of) in worktrees {
            for (n, ix) in rows_of.iter().enumerate() {
                let Some(k) = key(*ix) else {
                    // The worktree, for its tabs.
                    if n == 0 {
                        hits.push(Hit {
                            row: *ix,
                            project: in_project(&rows[*ix].project),
                            context: true,
                            ..Hit::default()
                        });
                    }
                    continue;
                };
                if top.is_none_or(|(t, _)| k > t) {
                    top = Some((k, hits.len()));
                }
                hits.push(matched[*ix].clone().expect("matched").1);
            }
        }
    }
    (hits, top.map_or(0, |(_, at)| at))
}

/// The picker's rows that match `query`, by index: each of its words
/// matches a row's name, or a worktree's project and branch, as a
/// subsequence, separators skipped, or is somewhere in its path. Without
/// a query, all but the rows only typing finds, in order; with one, best
/// match first: a name the query is, separators aside, then one it starts,
/// shorter first, then other matches by name, before a worktree found by
/// its project's name, before a match in the path alone. Matches about as
/// good keep the rows' order: the most recently used first.
pub fn rank(rows: &[Row], query: &str) -> Vec<usize> {
    use chasm_core::fuzzy::{EXACT, STEP, score};
    /// A worktree found by its project's name, a tier below one found by
    /// its own.
    const PROJECT: i32 = EXACT;
    /// A match in the path alone, below any by name.
    const PATH: i32 = -4 * EXACT;
    let words: Vec<&str> = query.split_whitespace().collect();
    if words.is_empty() {
        return filter(rows, query);
    }
    let mut ranked: Vec<(i32, usize)> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| !row.target.makes() && !row.target.is_action())
        .filter_map(|(ix, row)| {
            let path = chasm_core::os::path_key(Path::new(&row.path)).to_lowercase();
            // A worktree's project, and its project then branch.
            let project = (row.detail != row.title).then(|| {
                let both = format!("{} {}", row.detail, row.title);
                (row.detail.as_str(), both)
            });
            let total = words.iter().try_fold(0i32, |total, w| {
                let typed =
                    chasm_core::os::path_key(Path::new(&crate::paths::tilde(w))).to_lowercase();
                let typed = typed.trim_end_matches(std::path::is_separator);
                // A path typed whole finds its row as its name would.
                let in_path = match path == typed {
                    true => Some(EXACT),
                    false => path.contains(typed).then_some(PATH),
                };
                let by_project = project
                    .as_ref()
                    .and_then(|(name, both)| score(w, name).max(score(w, both)))
                    .map(|s| s - PROJECT);
                let best = [score(w, &row.title), by_project, in_path]
                    .into_iter()
                    .flatten()
                    .max()?;
                Some(total.saturating_add(best))
            })?;
            Some((total, ix))
        })
        .collect();
    // Ties, and matches less than a step apart, keep the rows' order:
    // recent first.
    ranked.sort_by_key(|&(total, ix)| (std::cmp::Reverse(total.div_euclid(STEP)), ix));
    // What typing offers to make comes after every match.
    let offers = (rows.iter().enumerate())
        .filter(|(_, row)| row.target.makes())
        .map(|(ix, _)| ix);
    let actions = (rows.iter().enumerate())
        .filter(|(_, row)| row.target.is_action())
        .map(|(ix, _)| ix);
    (ranked.into_iter().map(|(_, ix)| ix))
        .chain(offers)
        .chain(actions)
        .collect()
}

/// What ended the chooser, with the key that did, if one did: it is
/// still down when the chooser goes. Only the project picker uses [`Opens`].
#[derive(Debug)]
pub enum ChooserEvent {
    Chose(Target, Opens, Option<&'static str>),
    /// A project was made, whose main worktree opens, as `notice` says.
    Made {
        worktree: WorktreeRef,
        opens: Opens,
        notice: String,
    },
    Dismissed(Option<&'static str>),
    /// The project picker goes on at another machine, with what is typed.
    SwitchMachine {
        to: crate::hosts::HostId,
        query: String,
        opens: Opens,
    },
    /// Asks for Settings at the project roots.
    ProjectRoots,
    /// Asks for the config file in the editor.
    OpenConfig,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Windows,
    /// The project switcher.
    Switch,
    /// The project picker's default action on ↵.
    Projects(Opens),
}

/// What the project picker starts in the project it opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opens {
    /// Resume an existing project, or open a composer if empty.
    Project,
    Shell,
    Agent,
}

impl Opens {
    fn other(self) -> Self {
        match self {
            Self::Shell => Self::Agent,
            Self::Agent | Self::Project => Self::Shell,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Project => "open project",
            Self::Shell => "open shell",
            Self::Agent => "open agent",
        }
    }
}

/// A key's label on a row that makes a project, then opens it in `opens`.
fn makes_then(init: bool, opens: Opens) -> &'static str {
    match (init, opens) {
        (false, Opens::Shell) => "create, then shell",
        (false, Opens::Agent | Opens::Project) => "create, then agent",
        (true, Opens::Shell) => "set up git, then shell",
        (true, Opens::Agent | Opens::Project) => "set up git, then agent",
    }
}

/// What the project picker lists besides the registered projects.
struct RemoteBrowse {
    server_id: Option<crate::hosts::ServerId>,
    host_name: String,
    /// The home directory there, which a typed `~` stands for, once a path
    /// with one was typed and the server told.
    home: Option<String>,
    home_req: Option<FetchId>,
    browse_req: Option<(FetchId, String)>,
    browsed: Option<RemoteBrowseCache>,
    /// The listing `browsed` took the place of, which has the folder the
    /// path went into.
    earlier: Option<RemoteBrowseCache>,
    validate_req: Option<(FetchId, String)>,
    validated: Option<(String, chasm_protocol::CheckoutValidation)>,
}

impl RemoteBrowse {
    /// `query` with a leading `~` standing for the server's home, once that
    /// is known.
    fn full(&self, query: &str) -> String {
        crate::paths::expand_server_tilde(query.trim_start(), self.home.as_deref())
            .unwrap_or_else(|| query.to_owned())
    }

    /// `path` with the `~` that `query` was typed with.
    fn as_typed(&self, query: &str, path: String) -> String {
        let home = self.home.as_deref().map(|h| h.trim_end_matches('/'));
        match home.and_then(|home| path.strip_prefix(home)) {
            Some(rest) if crate::paths::is_tilded(query.trim_start()) => format!("~{rest}"),
            _ => path,
        }
    }

    /// What the server last listed in `dir`, if it is still known.
    fn listing(
        &self,
        dir: &str,
    ) -> Option<(String, Option<String>, Vec<chasm_protocol::DirectoryEntry>)> {
        let dir = dir.trim_end_matches('/');
        let cache = [&self.browsed, &self.earlier]
            .into_iter()
            .flatten()
            .find(|cache| cache.requested.trim_end_matches('/') == dir)?;
        let (_, parent, entries) = cache.result.as_ref().ok()?;
        Some((cache.requested.clone(), parent.clone(), entries.clone()))
    }

    /// The rows for the path typed. One that goes into a folder listed
    /// keeps that folder's row until the server says what it is, so the
    /// list doesn't empty in between.
    fn rows(&self, query: &str) -> Vec<Row> {
        let browsed = self.listing(remote_query_dir(query.trim()));
        let validated = remote_expected(query, self.validated.as_ref(), browsed.as_ref());
        let entered = (validated.is_none())
            .then(|| query.trim().strip_suffix('/'))
            .flatten()
            .and_then(|folder| {
                let (dir, _, entries) = self.listing(remote_query_dir(folder))?;
                let name = folder.rsplit_once('/')?.1;
                let entry = entries.iter().find(|e| e.name == name)?;
                Some(remote_folder_row(&self.host_name, &dir, entry))
            });
        let rows = remote_path_rows(&self.host_name, query, validated.as_ref(), browsed.as_ref());
        entered.into_iter().chain(rows).collect()
    }
}

struct Picker {
    hub: Entity<SyncHub>,
    model: Rc<SidebarModel>,
    /// Connected remote servers offered under More in the local picker.
    remote_servers: Vec<(crate::hosts::ServerId, String)>,
    /// Server-side browse & validation state for remote hosts.
    remote: Option<RemoteBrowse>,
    /// The profile shown, with several: only its repositories are listed,
    /// and those of none.
    profile: Option<String>,
    /// chasmd's repositories: those it last listed until it answers again.
    repos: Option<Vec<Repo>>,
    /// The roots chasmd scanned, where it makes a new project by its name.
    roots: Vec<RepoRoot>,
    /// What chasmd suggests while nothing but Home is listed.
    suggestions: Suggestions,
    /// A line under the field: what was just done, or how to go on.
    note: Option<Note>,
    /// The root sheet, shown in the picker's place until it ends.
    sheet: Option<(Entity<RootSheet>, Subscription)>,
    /// A suggested root being added.
    adding_root: bool,
    /// What the query, as it was, offers to make, once checked.
    offers: Option<(String, Vec<Row>)>,
    /// Checks what a query offers to make, off the UI thread; replaced,
    /// and so dropped, when the query changes.
    checking: Option<(String, Task<()>)>,
    /// The row whose project is being made, which picks nothing else
    /// meanwhile.
    making: Option<Target>,
    /// Why the last project asked for wasn't made.
    unmade: Option<String>,
    req: FetchId,
    /// Why chasmd couldn't list them.
    error: Option<String>,
    now_ms: i64,
}

/// A line under the picker's field.
#[derive(Clone, Debug, PartialEq)]
struct Note {
    text: String,
    /// What was asked went as asked, rather than a word on what to do.
    done: bool,
}

/// The window chooser's two lists, with profiles to tell apart: the
/// profile shown's and every profile's.
pub struct Scopes {
    /// Every profile's rows, whose profiles name the others' rows.
    pub all: Rc<SidebarModel>,
    /// The profile shown.
    pub shown: String,
    /// The rows of the list not shown.
    pub other: Vec<Row>,
    /// Every profile's rows are shown.
    pub everywhere: bool,
}

pub struct Chooser {
    mode: Mode,
    rows: Vec<Row>,
    /// The project picker's sources, in [`Mode::Projects`].
    picker: Option<Picker>,
    /// The window chooser's lists, with several profiles.
    scopes: Option<Scopes>,
    query: Entity<Editor>,
    /// The rows that match, by index.
    shown: Vec<usize>,
    /// `shown` is best match first, not under section headings.
    ranked: bool,
    /// The window chooser's rows shown under a query, as `shown`, with
    /// what each matched; empty otherwise.
    hits: Vec<Hit>,
    /// Which of `shown` matches best: what typing highlights.
    best: usize,
    /// The highlighted one of those.
    selected: usize,
    scroll: Reveal,
    /// It takes the place of another machine's picker, so it is drawn at
    /// once rather than when its list has settled.
    in_place: bool,
    /// The profile shown's list as it was when every profile's was
    /// asked for: the row highlighted and how far it was scrolled.
    left: Option<(Target, Point<Pixels>)>,
    focus: FocusHandle,
    /// Reading the directory a ⇥ completes in; replaced by the next ⇥.
    completing: Option<Task<()>>,
    _edits: Subscription,
}

impl EventEmitter<ChooserEvent> for Chooser {}

impl Focusable for Chooser {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Picker {
    /// Whether what `query` offers to make is checked.
    fn checked(&self, query: &str) -> bool {
        (self.offers.as_ref()).is_some_and(|(checked, _)| checked == query)
    }
}

impl Chooser {
    /// Whether the sheet that adds a folder has a path typed.
    pub fn adding_folder(&self, cx: &App) -> bool {
        (self.picker.as_ref().and_then(|p| p.sheet.as_ref()))
            .is_some_and(|(sheet, _)| sheet.read(cx).has_path(cx))
    }

    pub fn new(mode: Mode, rows: Vec<Row>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| chasm_ui::theme::editor("", |_| query_style(), cx));
        let edits = cx.subscribe(&query, |this, _, event, cx| {
            if matches!(event, EditorEvent::Edited) {
                this.refilter(cx);
            }
        });
        window.focus(&query.read(cx).focus_handle(cx), cx);
        let shown: Vec<usize> = (0..rows.len()).collect();
        // It opens on what the window shows; the switcher, on the project
        // last visited before it.
        let selected = match mode {
            Mode::Switch => 0,
            _ => rows.iter().position(|r| r.current).unwrap_or(0),
        };
        let scroll = Reveal::new();
        scroll.scroll_to_item(selected);
        Self {
            mode,
            rows,
            picker: None,
            scopes: None,
            query,
            shown,
            ranked: false,
            hits: Vec::new(),
            best: 0,
            selected,
            scroll,
            in_place: false,
            left: None,
            focus: cx.focus_handle(),
            completing: None,
            _edits: edits,
        }
    }

    /// The window chooser of the profile shown, `rows`, which with
    /// `scopes` lists every profile's when [`ToggleProfiles`] asks.
    pub fn windows(
        rows: Vec<Row>,
        scopes: Option<Scopes>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self::new(Mode::Windows, rows, window, cx);
        this.scopes = scopes;
        this
    }

    /// Whether the window chooser lists every profile's windows.
    pub fn everywhere(&self) -> bool {
        self.scopes.as_ref().is_some_and(|s| s.everywhere)
    }

    /// What is typed in the field.
    #[cfg(test)]
    pub fn typed(&self, cx: &App) -> String {
        self.query.read(cx).text().to_owned()
    }

    /// What the rows shown lead to, in order.
    #[cfg(test)]
    pub fn shown_targets(&self) -> Vec<Target> {
        (self.shown.iter())
            .map(|ix| self.rows[*ix].target.clone())
            .collect()
    }

    /// The highlighted row's target, and how far the list is scrolled.
    #[cfg(test)]
    pub fn view_state(&self) -> (Option<Target>, Point<Pixels>) {
        let target = (self.shown.get(self.selected)).map(|ix| self.rows[*ix].target.clone());
        (target, self.scroll.offset())
    }

    /// Lists every profile's windows instead of the profile shown's, or
    /// back, the list staying where it is: the profile shown's rows lead
    /// every profile's, so they stay in place and the rest follow them.
    /// The highlighted row stays highlighted if listed. Back from another
    /// profile's row, the profile shown's list is as it was left; failing
    /// that, what the window shows is highlighted.
    pub fn toggle_profiles(&mut self, cx: &mut Context<Self>) {
        let Some(scopes) = self.scopes.as_mut() else {
            return;
        };
        let kept = (self.shown.get(self.selected))
            .and_then(|ix| self.rows.get(*ix))
            .map(|r| r.target.clone());
        let left = match scopes.everywhere {
            false => {
                self.left = kept.clone().map(|t| (t, self.scroll.offset()));
                None
            }
            true => self.left.take(),
        };
        scopes.everywhere = !scopes.everywhere;
        std::mem::swap(&mut self.rows, &mut scopes.other);
        self.rebuild(cx);
        let at =
            |pick: &dyn Fn(&Row) -> bool| self.shown.iter().position(|ix| pick(&self.rows[*ix]));
        let listed = kept.and_then(|t| at(&|r| r.target == t));
        let restored = left.and_then(|(t, offset)| Some((at(&|r| r.target == t)?, offset)));
        match (listed, restored) {
            (Some(ix), _) => {
                self.selected = ix;
                self.scroll.scroll_to_item(ix);
            }
            (None, Some((ix, offset))) => {
                self.selected = ix;
                self.scroll.set_offset(offset);
            }
            (None, None) => {
                self.selected = at(&|r| r.current).unwrap_or(0);
                self.scroll.scroll_to_item(self.selected);
            }
        }
        cx.notify();
    }

    /// The project picker scoped to a [`HostHandle`]: lists the host's
    /// registered projects and repositories, and for remote hosts uses
    /// `FetchReq::BrowseDirectory` / `FetchReq::ValidateCheckout` instead of
    /// touching local disk.
    pub fn projects_on(
        handle: &crate::hosts::HostHandle,
        model: Rc<SidebarModel>,
        profile: Option<String>,
        opens: Opens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::projects(handle.hub().clone(), model, profile, opens, window, cx)
    }

    /// Goes on from another machine's picker, where `query` was typed.
    pub fn carry_on(&mut self, query: &str, cx: &mut Context<Self>) {
        self.in_place = true;
        if query.is_empty() {
            return;
        }
        self.query.update(cx, |editor, cx| {
            editor.set_text(query, cx);
            editor.select_range(query.len()..query.len(), cx);
        });
    }

    /// The machine after the picker's: this one, then the connected servers
    /// in the sidebar's order, and around.
    fn next_machine(&self, cx: &App) -> Option<(crate::hosts::HostId, SharedString)> {
        use crate::hosts::HostId;
        let here = self.picker.as_ref()?.hub.read(cx).host().clone();
        let registry = crate::hosts::HostRegistry::try_global(cx)?.read(cx);
        let machines: Vec<HostId> = std::iter::once(HostId::Local)
            .chain(
                (registry.remotes())
                    .map(|(id, entry)| (HostId::Remote(id.clone()), entry))
                    .filter(|(id, entry)| *id == here || entry.status(cx).is_ready())
                    .map(|(id, _)| id),
            )
            .collect();
        let at = machines.iter().position(|id| *id == here)?;
        let next = machines[(at + 1) % machines.len()].clone();
        let name = SharedString::from(registry.host_display_name(&next).to_owned());
        (next != here).then_some((next, name))
    }

    /// Moves the project picker to the next machine, unless it is making a
    /// project or adding a root on this one.
    pub fn switch_machine(&mut self, cx: &mut Context<Self>) {
        let Mode::Projects(opens) = self.mode else {
            return;
        };
        let busy = (self.picker.as_ref())
            .is_none_or(|p| p.making.is_some() || p.sheet.is_some() || p.adding_root);
        if busy {
            return;
        }
        if let Some((to, _)) = self.next_machine(cx) {
            let query = self.query.read(cx).text().to_owned();
            cx.emit(ChooserEvent::SwitchMachine { to, query, opens });
        }
    }

    /// The project picker: the registered projects and the repositories
    /// chasmd last listed at once, then its fresh list when it answers.
    pub fn projects(
        hub: Entity<SyncHub>,
        model: Rc<SidebarModel>,
        profile: Option<String>,
        opens: Opens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let now_ms = sidebar::now_ms();
        let host = hub.read(cx).host().clone();
        let is_remote = !host.is_local();
        let (remote_servers, host_name) = crate::hosts::HostRegistry::try_global(cx).map_or_else(
            || (Vec::new(), host.to_string()),
            |reg| {
                let reg = reg.read(cx);
                let connected = if is_remote {
                    Vec::new()
                } else {
                    reg.remotes()
                        .filter(|(_, entry)| entry.status(cx).is_ready())
                        .map(|(id, entry)| (id.clone(), entry.display_name().to_owned()))
                        .collect()
                };
                (connected, reg.host_display_name(&host).to_owned())
            },
        );
        let repos = hub.read(cx).repos().map(<[Repo]>::to_vec);
        let roots = hub.read(cx).repo_roots().to_vec();
        let suggestions = hub.read(cx).repo_suggestions().clone();
        let rows = project_rows_for_host(
            &model,
            repos.as_deref(),
            profile.as_deref(),
            "",
            &[],
            now_ms,
            is_remote,
        );
        let mut this = Self::new(Mode::Projects(opens), rows, window, cx);
        this.selected = 0;
        this.scroll.scroll_to_item(0);
        let me = cx.weak_entity();
        let req = hub.update(cx, |hub, _| {
            hub.fetch_to(FetchReq::Repos {}, me, Self::fetched)
        });
        this.picker = Some(Picker {
            hub,
            remote_servers,
            remote: is_remote.then_some(RemoteBrowse {
                server_id: host.remote_id().cloned(),
                host_name,
                home: None,
                home_req: None,
                browse_req: None,
                browsed: None,
                earlier: None,
                validate_req: None,
                validated: None,
            }),
            roots,
            suggestions,
            note: None,
            sheet: None,
            adding_root: false,
            // An empty query offers nothing.
            offers: Some((String::new(), Vec::new())),
            checking: None,
            making: None,
            unmade: None,
            model,
            profile,
            repos,
            req,
            error: None,
            now_ms,
        });
        this.rebuild(cx);
        this.selected = 0;
        this
    }

    /// Whether the picker, with no query, lists nothing but Home.
    fn lists_only_home(&self) -> bool {
        let Some(picker) = &self.picker else {
            return false;
        };
        let rows = project_rows(
            &picker.model,
            picker.repos.as_deref(),
            picker.profile.as_deref(),
            "",
            &[],
            picker.now_ms,
        );
        only_home(&rows)
    }

    /// Opens the root sheet in the picker's place.
    fn add_root(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(picker) = self.picker.as_mut() else {
            return;
        };
        let hub = picker.hub.clone();
        let sheet = cx.new(|cx| RootSheet::new(hub, "", window, cx));
        let ends = cx.subscribe_in(&sheet, window, |this, _, event, window, cx| {
            match event {
                RootSheetEvent::Added { path, repos } => {
                    this.root_added(path, *repos, cx);
                }
                RootSheetEvent::Dismissed => {}
                RootSheetEvent::OpenConfig => cx.emit(ChooserEvent::OpenConfig),
            }
            if let Some(picker) = this.picker.as_mut() {
                picker.sheet = None;
            }
            window.focus(&this.query.read(cx).focus_handle(cx), cx);
            cx.notify();
        });
        picker.sheet = Some((sheet, ends));
        cx.notify();
    }

    /// Says a root was added, and lists what it holds.
    fn root_added(&mut self, path: &str, repos: usize, cx: &mut Context<Self>) {
        if let Some(picker) = self.picker.as_mut() {
            picker.note = Some(Note {
                text: format!(
                    "Added {} · {}",
                    crate::paths::tilde(path),
                    match repos {
                        0 => "no repositories yet".to_owned(),
                        n => crate::root_sheet::repositories(n),
                    }
                ),
                done: true,
            });
        }
        self.refetch(cx);
    }

    /// Adds the suggested root at `path` as it is, its repositories shown
    /// on its row already.
    fn add_suggested_root(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(picker) = self.picker.as_mut().filter(|p| !p.adding_root) else {
            return;
        };
        if !picker.hub.read(cx).state().can_act() {
            return;
        }
        let repos = (picker.suggestions.roots.iter())
            .find(|r| r.path == path)
            .map_or(0, |r| r.repos.len());
        picker.adding_root = true;
        let me = cx.weak_entity();
        let action = Action::AddProjectRoot { path: path.clone() };
        picker.hub.update(cx, |hub, _| {
            hub.act_then(action, me, move |this: &mut Self, _, result, cx| {
                if let Some(picker) = this.picker.as_mut() {
                    picker.adding_root = false;
                }
                match result {
                    ActResult::Done { .. } => this.root_added(&path, repos, cx),
                    ActResult::Rejected { reason } => {
                        if let Some(picker) = this.picker.as_mut() {
                            picker.unmade = Some(format!(
                                "Couldn't add {}: {}",
                                crate::paths::tilde(&path),
                                crate::actions::draft::describe(&reason)
                            ));
                        }
                    }
                }
                cx.notify();
            })
        });
        cx.notify();
    }

    /// Opens the folder the system's dialog chooses, as a typed path would
    /// open; where there is no dialog, the field takes the path instead.
    fn open_folder(&mut self, opens: Opens, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chosen) = crate::folder_dialog::choose("Open", cx) else {
            return self.no_dialog(window, cx);
        };
        cx.spawn_in(window, async move |this, cx| {
            let chosen = chosen.await;
            this.update_in(cx, |this, window, cx| match chosen {
                Ok(Some(path)) => {
                    let path = path.to_string_lossy().into_owned();
                    cx.emit(ChooserEvent::Chose(Target::OpenRepo(path), opens, None));
                }
                Ok(None) => window.focus(&this.query.read(cx).focus_handle(cx), cx),
                Err(()) => this.no_dialog(window, cx),
            })
            .ok();
        })
        .detach();
    }

    /// Without a folder dialog, the field starts a path to type.
    fn no_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.query.update(cx, |editor, cx| {
            editor.replace_all("~/", cx);
            editor.select_range(2..2, cx);
        });
        if let Some(picker) = self.picker.as_mut() {
            picker.note = Some(Note {
                text: "The folder dialog isn't available. Type a path above; ⇥ completes it."
                    .into(),
                done: false,
            });
        }
        window.focus(&self.query.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    /// Asks chasmd for the repositories again, as after a root is added.
    fn refetch(&mut self, cx: &mut Context<Self>) {
        let me = cx.weak_entity();
        let Some(picker) = self.picker.as_mut() else {
            return;
        };
        picker.req = (picker.hub).update(cx, |hub, _| {
            hub.fetch_to(FetchReq::Repos {}, me, Self::fetched)
        });
    }

    fn fetched(&mut self, fetched: &Fetched, cx: &mut Context<Self>) {
        let Some(picker) = self.picker.as_mut() else {
            return;
        };
        if let Some(remote) = picker.remote.as_mut() {
            if remote.home_req == Some(fetched.req) {
                match &fetched.body {
                    Ok(FetchBody::HostInfo { info }) if info.home.is_some() => {
                        remote.home = info.home.clone();
                        self.rebuild_keeping(cx);
                    }
                    // One that doesn't tell isn't asked again.
                    Ok(_) => {}
                    Err(_) => remote.home_req = None,
                }
                return;
            }
            if remote
                .browse_req
                .as_ref()
                .is_some_and(|(id, _)| *id == fetched.req)
            {
                let requested = remote.browse_req.take().map(|(_, d)| d).unwrap_or_default();
                let result = match &fetched.body {
                    Ok(FetchBody::BrowseDirectory {
                        path,
                        parent,
                        entries,
                        ..
                    }) => Ok((path.clone(), parent.clone(), entries.clone())),
                    Ok(other) => Err(format!("unexpected response: {other:?}")),
                    Err(FetchError::Internal { message }) => Err(message.clone()),
                    Err(err) => Err(format!("{err:?}")),
                };
                remote.earlier = remote.browsed.take();
                remote.browsed = Some(RemoteBrowseCache { requested, result });
                self.rebuild_keeping(cx);
                return;
            }
            if remote
                .validate_req
                .as_ref()
                .is_some_and(|(id, _)| *id == fetched.req)
            {
                let asked = remote
                    .validate_req
                    .take()
                    .map(|(_, p)| p)
                    .unwrap_or_default();
                if let Ok(FetchBody::ValidateCheckout { result }) = &fetched.body {
                    remote.validated = Some((asked, result.clone()));
                } else if let Err(err) = &fetched.body {
                    remote.validated = Some((
                        asked,
                        chasm_protocol::CheckoutValidation::Unreadable {
                            message: match err {
                                FetchError::Internal { message } => message.clone(),
                                other => format!("{other:?}"),
                            },
                        },
                    ));
                }
                self.rebuild_keeping(cx);
                return;
            }
        }
        if picker.req != fetched.req {
            return;
        }
        let error = match &fetched.body {
            Ok(FetchBody::Repos {
                repos,
                roots,
                suggestions,
            }) => {
                let first = picker.repos.is_none();
                picker.repos = Some(repos.clone());
                picker.suggestions = suggestions.clone();
                if first || picker.roots != *roots {
                    picker.roots = roots.clone();
                    // Checked again in the roots as they are now.
                    picker.offers = None;
                    picker.checking = None;
                }
                None
            }
            Ok(other) => Some(format!("unexpected answer {other:?}")),
            Err(FetchError::Internal { message }) => Some(message.clone()),
            Err(e) => Some(format!("{e:?}")),
        };
        // A failed refresh leaves the list it had.
        picker.error = error.filter(|_| picker.repos.is_none());
        self.rebuild_keeping(cx);
    }

    /// Rebuilds the rows for a new list, the highlighted row staying
    /// highlighted.
    fn rebuild_keeping(&mut self, cx: &mut Context<Self>) {
        let kept = self
            .shown
            .get(self.selected)
            .and_then(|ix| self.rows.get(*ix))
            .map(|r| r.target.clone())
            // An action highlighted while nothing else was listed gives
            // way to the list.
            .filter(|t| !t.is_action());
        self.rebuild(cx);
        self.selected = kept
            .and_then(|t| self.shown.iter().position(|ix| self.rows[*ix].target == t))
            .unwrap_or(0);
        self.scroll.scroll_to_item(self.selected);
        cx.notify();
    }

    /// The rows for the query as it is, and those of them shown: what it
    /// offers to make once checked, which [`Self::check_offers`] starts.
    fn rebuild(&mut self, cx: &mut Context<Self>) {
        let query = self.query.read(cx).text().to_owned();
        self.check_offers(&query, cx);
        let query = match self.picker.as_ref().and_then(|p| p.remote.as_ref()) {
            Some(remote) => remote.full(&query),
            None => query,
        };
        match &self.picker {
            Some(picker) => {
                let is_remote = picker.remote.is_some();
                let remote_rows =
                    (picker.remote.as_ref()).map_or_else(Vec::new, |r| r.rows(&query));
                let offers = if is_remote {
                    remote_rows.as_slice()
                } else {
                    (picker.offers.as_ref())
                        .filter(|(checked, _)| *checked == query)
                        .map_or(&[][..], |(_, rows)| rows.as_slice())
                };
                let listed = project_rows_for_host(
                    &picker.model,
                    picker.repos.as_deref(),
                    picker.profile.as_deref(),
                    &query,
                    offers,
                    picker.now_ms,
                    is_remote,
                );
                let home_only = !is_remote && picker.repos.is_some() && self.lists_only_home();
                let mut rows = match home_only {
                    true => suggested_rows(
                        &picker.suggestions,
                        picker.profile.as_deref(),
                        picker.now_ms,
                    ),
                    false => Vec::new(),
                };
                rows.extend(listed);
                let (top_actions, mut more_actions) =
                    action_rows_split(is_remote, home_only, &picker.remote_servers);
                if let Some(remote) = &picker.remote
                    && let Some(server_id) = &remote.server_id
                {
                    more_actions.push(remote_copy_action(server_id.clone(), &remote.host_name));
                }
                // Keep folder browsing visible above even a long project list,
                // while remote servers always sit below local projects under More.
                if self.mode == Mode::Projects(Opens::Project) && query.trim().is_empty() {
                    rows.splice(..0, top_actions);
                } else {
                    rows.extend(top_actions);
                }
                rows.extend(more_actions);
                self.rows = rows;
                self.shown = rank(&self.rows, &query);
                self.ranked = !query.trim().is_empty();
            }
            None if self.mode == Mode::Windows => {
                let (hits, best) = group(&self.rows, &query);
                self.shown = hits.iter().map(|h| h.row).collect();
                self.hits = if query.trim().is_empty() {
                    Vec::new()
                } else {
                    hits
                };
                self.best = best;
                self.ranked = false;
            }
            None => {
                self.shown = rank(&self.rows, &query);
                self.best = 0;
            }
        }
    }

    /// Starts checking what `query` offers to make, unless it is checked
    /// or being checked already; the rows take the offers when they come,
    /// if the query is still the same.
    fn check_offers(&mut self, query: &str, cx: &mut Context<Self>) {
        let me = cx.weak_entity();
        let Some(picker) = self.picker.as_mut() else {
            return;
        };
        if let Some(remote) = picker.remote.as_mut() {
            if crate::paths::is_tilded(query.trim())
                && remote.home.is_none()
                && remote.home_req.is_none()
            {
                let me = me.clone();
                remote.home_req = Some(picker.hub.update(cx, |hub, _| {
                    hub.fetch_to(FetchReq::HostInfo {}, me, Self::fetched)
                }));
            }
            let full = remote.full(query);
            let trimmed = full.trim();
            if !trimmed.starts_with('/') {
                return;
            }
            let dir = remote_query_dir(trimmed);
            let need_browse = remote
                .browsed
                .as_ref()
                .is_none_or(|cache| cache.requested != dir)
                && remote.browse_req.as_ref().is_none_or(|(_, d)| d != dir);
            let need_validate = remote.validated.as_ref().is_none_or(|(p, _)| p != trimmed)
                && remote
                    .validate_req
                    .as_ref()
                    .is_none_or(|(_, p)| p != trimmed);
            if need_browse {
                let req = picker.hub.update(cx, |hub, _| {
                    hub.fetch_to(
                        FetchReq::BrowseDirectory {
                            path: dir.to_owned(),
                            after: None,
                            limit: chasm_protocol::MAX_DIRECTORY_ENTRIES,
                        },
                        me.clone(),
                        Self::fetched,
                    )
                });
                remote.browse_req = Some((req, dir.to_owned()));
            }
            if need_validate {
                let req = picker.hub.update(cx, |hub, _| {
                    hub.fetch_to(
                        FetchReq::ValidateCheckout {
                            path: trimmed.to_owned(),
                        },
                        me,
                        Self::fetched,
                    )
                });
                remote.validate_req = Some((req, trimmed.to_owned()));
            }
            return;
        }
        if picker.checked(query) || picker.checking.as_ref().is_some_and(|(q, _)| q == query) {
            return;
        }
        let roots = offer_roots(&picker.roots, picker.profile.as_deref());
        // Until chasmd lists them, no roots isn't none.
        let unknown = picker.repos.is_none() && roots.is_empty();
        let home = crate::paths::home_dir();
        let asked = query.to_owned();
        let task = cx.background_spawn({
            let asked = asked.clone();
            async move {
                match unknown {
                    true => Vec::new(),
                    false => offers(&asked, &roots, home.as_deref()),
                }
            }
        });
        let checking = cx.spawn({
            let asked = asked.clone();
            async move |this, cx| {
                let offers = task.await;
                this.update(cx, |this, cx| {
                    if this.query.read(cx).text() != asked {
                        return;
                    }
                    let Some(picker) = this.picker.as_mut() else {
                        return;
                    };
                    picker.offers = Some((asked, offers));
                    this.rebuild_keeping(cx);
                })
                .ok();
            }
        });
        picker.checking = Some((asked, checking));
    }

    fn refilter(&mut self, cx: &mut Context<Self>) {
        // The row being made stays, and stays selected.
        if self.making() {
            return;
        }
        let query = self.query.read(cx).text().to_owned();
        if let Some(picker) = self.picker.as_mut() {
            picker.unmade = None;
            // How to go on without the dialog holds while a path is typed.
            if picker
                .note
                .as_ref()
                .is_some_and(|n| n.done || !query.starts_with('~'))
            {
                picker.note = None;
            }
        }
        self.rebuild(cx);
        self.selected = self.best;
        self.scroll.scroll_to_item(self.best);
        cx.notify();
    }

    /// The query completed to the directory of the row highlighted, if that
    /// is further along the path typed.
    fn completed_to_selected(&self, query: &str) -> Option<String> {
        let row = self.rows.get(*self.shown.get(self.selected)?)?;
        let dir = match &row.target {
            Target::OpenRepo(path) => path,
            Target::NewShell(worktree) => &worktree.path,
            _ => return None,
        };
        let home = match self.picker.as_ref().and_then(|p| p.remote.as_ref()) {
            Some(remote) => remote.home.as_ref().map(PathBuf::from),
            None => crate::paths::home_dir(),
        };
        complete_to(query, dir, home.as_deref())
    }

    /// Completes a typed path: as a shell's ⇥ does, and to the row
    /// highlighted where that gets no further or the user moved to it. The
    /// directory is read off the UI thread; typed on meanwhile, or once a
    /// project is being made, the query keeps what it has.
    fn complete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(picker) = self.picker.as_ref() else {
            return;
        };
        if self.making() {
            return;
        }
        let query = self.query.read(cx).text().to_owned();
        let to_row = self.completed_to_selected(&query);
        let moved = self.selected != self.best;
        let pick = move |shared: Option<String>| match moved {
            true => to_row.or(shared),
            false => shared.or(to_row),
        };
        if let Some(remote) = picker.remote.as_ref() {
            let full = remote.full(&query);
            let browsed = remote.listing(remote_query_dir(full.trim()));
            let shared = remote_complete_from_entries(&full, browsed.as_ref())
                .map(|done| remote.as_typed(&query, done));
            if let Some(done) = pick(shared) {
                self.query.update(cx, |editor, cx| {
                    editor.replace_all(&done, cx);
                    editor.select_range(done.len()..done.len(), cx);
                });
                window.focus(&self.query.read(cx).focus_handle(cx), cx);
            }
            return;
        }
        let read = cx.background_spawn({
            let query = query.clone();
            async move { complete_path(&query) }
        });
        self.completing = Some(cx.spawn_in(window, async move |this, cx| {
            let Some(done) = pick(read.await) else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                if this.picker.is_none() || this.making() || this.query.read(cx).text() != query {
                    return;
                }
                this.query.update(cx, |editor, cx| {
                    editor.replace_all(&done, cx);
                    editor.select_range(done.len()..done.len(), cx);
                });
                window.focus(&this.query.read(cx).focus_handle(cx), cx);
            })
            .ok();
        }));
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let n = self.shown.len();
        if n == 0 {
            return;
        }
        self.selected = (self.selected as isize + by).rem_euclid(n as isize) as usize;
        self.scroll.scroll_to_item(self.selected);
        cx.notify();
    }

    /// Chooses the row shown `at` with the default or alternate action.
    fn choose(
        &mut self,
        at: usize,
        other: bool,
        key: Option<&'static str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let opens = match self.mode {
            Mode::Windows | Mode::Switch => Opens::Shell,
            Mode::Projects(opens) if other => opens.other(),
            Mode::Projects(opens) => opens,
        };
        // While a project is made, nothing else is picked.
        if self.making() {
            return;
        }
        let Some(row) = self.shown.get(at).and_then(|ix| self.rows.get(*ix)) else {
            return;
        };
        match &row.target {
            Target::Unusable(_) => {}
            Target::OpenFolder => self.open_folder(opens, window, cx),
            Target::AddRoot => self.add_root(window, cx),
            Target::AddSuggestedRoot(path) => {
                let path = path.clone();
                self.add_suggested_root(path, cx);
            }
            Target::Create { path, init } => {
                let (path, init) = (path.clone(), *init);
                self.make(row.target.clone(), path, init, opens, cx);
            }
            target => cx.emit(ChooserEvent::Chose(target.clone(), opens, key)),
        }
    }

    /// A project is being made, which the picker waits for.
    fn making(&self) -> bool {
        (self.picker.as_ref()).is_some_and(|p| p.making.is_some())
    }

    /// Ends the chooser, unless it waits for a project being made by a
    /// chasmd still connected to answer.
    fn dismiss(&mut self, key: Option<&'static str>, cx: &mut Context<Self>) {
        let waits = (self.picker.as_ref())
            .is_some_and(|p| p.making.is_some() && p.hub.read(cx).state().can_act());
        if !waits {
            cx.emit(ChooserEvent::Dismissed(key));
        }
    }

    /// Asks chasmd to make the project `target` offers, then opens it in
    /// `opens`; until it answers, nothing else is picked.
    fn make(
        &mut self,
        target: Target,
        path: String,
        init: bool,
        opens: Opens,
        cx: &mut Context<Self>,
    ) {
        let Some(picker) = self.picker.as_mut().filter(|p| p.making.is_none()) else {
            return;
        };
        if !picker.hub.read(cx).state().can_act() {
            picker.unmade = Some("chasmd isn't connected: nothing was made.".into());
            cx.notify();
            return;
        }
        picker.making = Some(target);
        picker.unmade = None;
        let shown = crate::paths::tilde(&path);
        let action = Action::CreateProject { path, init };
        let this = cx.weak_entity();
        picker.hub.update(cx, |hub, _| {
            hub.act_then(action, this, move |this: &mut Self, _, result, cx| {
                let Some(picker) = this.picker.as_mut() else {
                    return;
                };
                picker.making = None;
                match result {
                    ActResult::Done {
                        created: Some(Created::Project { project, root }),
                        ..
                    } => {
                        let notice = match init {
                            true => format!("Set up git in {shown}: git init and an empty first commit; its files stay untracked."),
                            false => format!("Created {shown}: git init and an empty first commit."),
                        };
                        cx.emit(ChooserEvent::Made {
                            worktree: WorktreeRef { project, path: root },
                            opens,
                            notice,
                        });
                    }
                    ActResult::Done { .. } => {}
                    ActResult::Rejected { reason } => {
                        picker.unmade = Some(crate::actions::draft::describe(&reason));
                    }
                }
                cx.notify();
            })
        });
        cx.notify();
    }

    /// A row, under its project's heading if it is the first shown of
    /// that project: one item of the list, so it scrolls into view whole.
    /// Its line is built only while in view.
    fn row(&self, at: usize, row: &Row, cx: &Context<Self>) -> AnyElement {
        let this = cx.entity();
        let line = in_view(style::r(ROW), move |_, cx| {
            div().children(this.update(cx, |this, cx| {
                let row = this.rows.get(*this.shown.get(at)?)?;
                Some(this.line(at, row, cx))
            }))
        });
        let heading = match at.checked_sub(1) {
            _ if row.project.is_empty() || self.ranked => None,
            None => Some(true),
            Some(prev) => self
                .shown
                .get(prev)
                .and_then(|ix| self.rows.get(*ix))
                .is_none_or(|p| p.project != row.project || p.profile != row.profile)
                .then_some(false),
        };
        let Some(first) = heading else {
            return line.into_any_element();
        };
        // Listing every profile's, each heading says whose its project is.
        let everywhere = self.scopes.as_ref().filter(|s| s.everywhere);
        let whose_heading = everywhere.and_then(|scopes| {
            let profile = row.profile.as_deref().unwrap_or(&scopes.shown);
            crate::switcher::mark(&scopes.all, None, Some(profile))
        });
        div()
            .flex_none()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .px(style::r(10.))
                    .pt(style::r(if first { 4. } else { 8. }))
                    .pb(style::r(4.))
                    .ty(style::ty::CAPTION)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(style::muted())
                    .flex()
                    .items_center()
                    .gap(style::r(8.))
                    .child(crate::chat::composer::marked(
                        &row.project,
                        self.hits.get(at).map_or(&[][..], |h| h.project.as_slice()),
                        &[],
                    ))
                    .children(whose_heading),
            )
            .child(line)
            .into_any_element()
    }

    /// A row's line, under its project's heading if it has one.
    fn line(&self, at: usize, row: &Row, cx: &Context<Self>) -> impl IntoElement + use<> {
        let selected = at == self.selected;
        let tab = matches!(row.target, Target::Tab(..));
        let picker = self.picker.is_some();
        let switch = self.mode == Mode::Switch;
        let unusable = matches!(row.target, Target::Unusable(_));
        // Its path column says what it does, in words.
        let described = row.target.is_action() || matches!(row.target, Target::AddSuggestedRoot(_));
        // Being made: its tag says so.
        let making = (self.picker.as_ref()).is_some_and(|p| p.making.as_ref() == Some(&row.target));
        let said = match (&row.target, making) {
            (Target::Create { init: false, .. }, true) => Some("creating…".to_owned()),
            (Target::Create { init: true, .. }, true) => Some("setting up…".to_owned()),
            _ => row.tag.clone(),
        };
        let live = row.live || making;
        // A project's name in the picker, not a branch or a typed path.
        let project = switch
            || (picker
                && !row.project.is_empty()
                && row
                    .glyph
                    .is_some_and(|(g, _)| matches!(g, Icon::Repo | Icon::Folder)));
        // What it matched, and whether it is listed only for its tabs.
        let hit = self.hits.get(at);
        let context = hit.is_some_and(|h| h.context);
        let marks = |text: &str, at: Option<&Vec<usize>>| {
            crate::chat::composer::marked(text, at.map_or(&[][..], Vec::as_slice), &[])
        };
        // A tab shown without its worktree's row above says whose it is.
        let orphan = match &row.target {
            Target::Tab(worktree, _) => !self.shown[..at]
                .iter()
                .rev()
                .map(|ix| &self.rows[*ix].target)
                .find(|t| !matches!(t, Target::Tab(w, _) if w == worktree))
                .is_some_and(|t| matches!(t, Target::Worktree(w) if w == worktree)),
            _ => false,
        };
        let mark = match (&row.glyph, tab) {
            (Some((glyph, tone)), _) => status_icon(*glyph, style::icon::I13, tone.color()),
            (None, true) => status_icon(Icon::Terminal, style::icon::I13, style::muted()),
            (None, false) => status_icon(
                Icon::Branch,
                style::icon::I13,
                if selected {
                    style::muted()
                } else {
                    style::faint()
                },
            ),
        };
        // The role whose baseline all the row's text shares.
        let base = style::ty::UI;
        // A worktree is named by its branch, a shell's tab by what it runs.
        let named = if row.verb.is_some() || row.target.is_action() || project {
            base
        } else if !tab || row.glyph.is_none() || picker {
            style::ty::CODE
        } else {
            base
        };
        // Why nothing can be made there, in words.
        let worded = unusable || described;
        let count = match (tab, row.tabs) {
            (true, _) if row.panes > 1 => Some(format!("{} panes", row.panes)),
            (false, Some(0)) => Some("no tabs".to_owned()),
            (false, Some(1)) => Some("1 tab".to_owned()),
            (false, Some(n)) => Some(format!("{n} tabs")),
            _ => None,
        };
        div()
            .id(("chooser-row", at))
            .flex_none()
            .h(style::r(ROW))
            // Ranked, a worktree isn't under its project's row.
            .pl(style::r(match (tab, row.typed_only && !self.ranked) {
                (true, _) => 52.,
                (false, true) => 44.,
                (false, false) => 30.,
            }))
            .pr(style::r(10.))
            .flex()
            .items_center()
            .gap(style::r(10.))
            .rounded(style::radius::R7)
            .when(!unusable, |d| d.cursor_pointer())
            .when(selected, |d| d.bg(style::sel()))
            // The pointer moves the highlight, so only one row is lit.
            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                if this.selected != at {
                    this.selected = at;
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.choose(at, e.modifiers.secondary(cx), None, window, cx);
                }),
            )
            .when(tab, |d| {
                d.child(
                    div()
                        .flex_none()
                        .w(style::r(10.))
                        .flex()
                        .justify_end()
                        .text_color(style::muted())
                        .child(SharedString::from(
                            row.number.map(|n| n.to_string()).unwrap_or_default(),
                        ))
                        .beside(style::ty::CAPTION.mono(), base),
                )
            })
            .child(
                div()
                    .flex_none()
                    .w(style::r(if tab { 30. } else { 16. }))
                    .flex()
                    .justify_center()
                    .child(mark),
            )
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_color(if context {
                        style::faint()
                    } else {
                        style::text()
                    })
                    .map(|d| {
                        // A project to make goes by its name, after what
                        // picking it does.
                        if let Some(verb) = row.verb {
                            let name = div().child(SharedString::from(row.title.clone()));
                            let name = match unusable {
                                true => name.beside(style::ty::CODE, base),
                                false => name.font_weight(FontWeight::SEMIBOLD).beside(base, base),
                            };
                            return d.flex().gap(style::r(5.)).child(verb).child(name);
                        }
                        d.when(row.target.is_action(), |d| d.text_color(style::text2()))
                            .when(project, |d| d.font_weight(FontWeight::SEMIBOLD))
                            .child(marks(&row.title, hit.map(|h| &h.title)))
                    })
                    .beside(named, base),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_color(if worded {
                        style::muted()
                    } else {
                        style::faint()
                    })
                    // The switcher says where a project resumes.
                    .when(!tab && !switch, |d| {
                        d.child(marks(&row.path, hit.map(|h| &h.path)))
                    })
                    .when(switch, |d| d.child(SharedString::from(row.detail.clone())))
                    .when(orphan, |d| d.child(SharedString::from(row.detail.clone())))
                    .beside(
                        match worded {
                            true => style::ty::CAPTION,
                            false => style::ty::CAPTION.mono(),
                        },
                        base,
                    ),
            )
            .children(
                row.pr
                    .as_ref()
                    .map(|pr| sidebar::pr_badge(format!("chooser-pr-{at}"), pr, true)),
            )
            .when(row.current, |d| {
                d.child(tag(if tab { "here" } else { "current" }))
            })
            .children(count.map(|c| {
                div()
                    .flex_none()
                    .text_color(style::faint())
                    .child(SharedString::from(c))
                    .beside(style::ty::CAPTION, base)
            }))
            .children(
                crate::dev_control::maybe_target(|| match &row.target {
                    Target::OpenFolder => "picker-open-folder".to_owned(),
                    Target::OpenRemoteProject(id) => format!("picker-open-remote-{id}"),
                    Target::CopyFromLocal(id) => format!("picker-copy-from-local-{id}"),
                    Target::AddRoot => "picker-add-root".to_owned(),
                    Target::AddSuggestedRoot(_) => format!("picker-suggested-root-{at}"),
                    _ => format!("chooser-row-{at}"),
                })
                .filter(|_| described),
            )
            .children(said.map(|t| {
                div()
                    .flex_none()
                    .text_color(if live { style::run() } else { style::faint() })
                    .child(SharedString::from(t))
                    .beside(style::ty::CAPTION, base)
            }))
    }
}

/// A pill naming where the window is now.
pub(crate) fn tag(text: &'static str) -> impl IntoElement {
    div()
        .flex_none()
        .h(style::r(17.))
        .px(style::r(6.))
        .flex()
        .items_center()
        .rounded(style::radius::R9)
        .border_1()
        .border_color(style::edge())
        .ty(style::ty::MICRO)
        .text_color(style::muted())
        .child(text)
}

pub(crate) fn query_style() -> EditorStyle {
    chasm_ui::theme::Palette::current().inline_editor_style(style::ty::TITLE)
}

pub(crate) fn key_hint<T: Into<SharedString> + Clone, W: Into<SharedString>>(
    keys: &[T],
    what: W,
) -> impl IntoElement + use<T, W> {
    div()
        .flex()
        .items_center()
        .gap(style::r(5.))
        .children(keys.iter().map(|key| {
            div()
                .min_w(style::r(17.))
                .h(style::r(17.))
                .px(style::r(4.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(style::radius::R4)
                .border_1()
                .border_color(style::edge())
                .bg(style::panel2())
                .ty(style::ty::MICRO)
                .font_weight(FontWeight::MEDIUM)
                .text_color(style::muted())
                .child(Into::<SharedString>::into(key.clone()))
        }))
        .child(what.into())
}

impl Render for Chooser {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The root sheet is shown in the picker's place, which it returns
        // to.
        if let Some((sheet, _)) = self.picker.as_ref().and_then(|p| p.sheet.as_ref()) {
            return sheet.clone().into_any_element();
        }
        let (placeholder, enter, other, empty) = match self.mode {
            Mode::Windows if self.everywhere() => (
                "Choose a window in any profile: project, branch, tab or path",
                "show",
                None,
                "No window or worktree matches in any profile.",
            ),
            Mode::Windows => (
                "Choose a window: project, branch, tab or path",
                "show",
                None,
                "No window or worktree matches.",
            ),
            Mode::Switch => (
                "Switch project…  name, session or ~/path",
                "switch",
                None,
                "No project matches.",
            ),
            Mode::Projects(opens) => (
                match opens {
                    Opens::Project => "Open project…  name, branch or ~/path",
                    Opens::Shell => "New shell in…  name, branch or ~/path",
                    Opens::Agent => "Open agent in project…  name, branch or ~/path",
                },
                opens.label(),
                Some(opens.other().label()),
                "No project matches.",
            ),
        };
        let error = self.picker.as_ref().and_then(|p| p.error.clone());
        let unmade = self.picker.as_ref().and_then(|p| p.unmade.clone());
        // On a row that makes a project, the keys say what follows; on one
        // that can't, there is nothing to pick.
        let (enter, other) = match self
            .shown
            .get(self.selected)
            .map(|ix| &self.rows[*ix].target)
        {
            Some(Target::Create { init, .. }) => match self.mode {
                Mode::Projects(opens) => (
                    Some(makes_then(*init, opens)),
                    Some(makes_then(*init, opens.other())),
                ),
                _ => (Some(enter), other),
            },
            Some(Target::Unusable(_)) => (None, None),
            Some(Target::OpenFolder) => (Some("choose a folder"), None),
            Some(Target::OpenRemoteProject(_)) => (Some("open on server"), None),
            Some(Target::CopyFromLocal(_)) => (Some("choose local project"), None),
            Some(Target::AddRoot) => (Some("add a project root"), None),
            Some(Target::AddSuggestedRoot(_)) => (Some("add as project root"), None),
            _ => (Some(enter), other),
        };
        let note = self.picker.as_ref().and_then(|p| p.note.clone());
        let empty_query = self.query.read(cx).text().trim().is_empty();
        // Why nothing but Home is listed, once chasmd has said what it is.
        let explained = (self.picker.as_ref())
            .filter(|p| p.repos.is_some() && empty_query && self.lists_only_home())
            .map(|p| {
                let profile = (p.profile.as_deref()).map(|id| {
                    let label = (p.model.profile(id)).map_or(id, |row| row.label.as_str());
                    (id, label)
                });
                explain(&p.roots, profile)
            });
        let has_explained = explained.is_some();
        // Under a list with projects, the roots that couldn't be scanned.
        let trouble = (self.picker.as_ref())
            .filter(|p| p.repos.is_some() && explained.is_none() && !self.lists_only_home())
            .and_then(|p| root_trouble(&p.roots, p.profile.as_deref()));
        // Until chasmd first lists the repositories, nothing shown isn't
        // nothing matching.
        let loading =
            (self.picker.as_ref()).is_some_and(|p| p.repos.is_none() && p.error.is_none());
        // Nor while what the query offers to make is being checked.
        let query = self.query.read(cx).text();
        let checking = (self.picker.as_ref()).is_some_and(|p| !p.checked(query));
        let rows: Vec<_> = self
            .shown
            .iter()
            .enumerate()
            .filter_map(|(at, ix)| Some(self.row(at, self.rows.get(*ix)?, cx)))
            .collect();
        // The actions are listed whatever is typed, and a name that can't
        // be made only says why: neither is something to pick.
        let none = (self.shown.iter()).all(|ix| {
            let target = &self.rows[*ix].target;
            target.is_action() || matches!(target, Target::Unusable(_))
        });
        let actions_only = !rows.is_empty();
        let max_h = list_max_h(window);
        self.scroll.retry(window);
        // Transparent until its list is scrolled to the row it opens on, so
        // it appears where it settles; still painted, so its keys work.
        let settling = self.scroll.settling() && !self.in_place;
        // The window chooser's key, pressed again, widens it to every
        // profile and back.
        let profiles_hint = (self.scopes.as_ref())
            .zip(crate::keymap::direct_shortcut(
                crate::prefix::Cmd::ChooseWindow,
                cx,
            ))
            .map(|(scopes, key)| {
                let what = match scopes.everywhere {
                    true => "this profile",
                    false => "all profiles",
                };
                key_hint(&[SharedString::from(key)], what)
            });
        self.query
            .update(cx, |e, _| e.sync_placeholder(placeholder));
        // With servers, the picker names the machine it browses, and its key
        // pressed again goes to the next.
        let remote_host = (self.picker.as_ref())
            .and_then(|p| p.remote.as_ref())
            .map(|r| SharedString::from(r.host_name.clone()));
        let next_machine = self.next_machine(cx);
        let machine = match &remote_host {
            Some(name) => Some((Icon::Server, name.clone())),
            None => next_machine
                .is_some()
                .then(|| (Icon::Laptop, crate::hosts::local_display_name().into())),
        };
        let machine_hint = next_machine.clone().and_then(|(_, name)| {
            let key = crate::keymap::direct_shortcut(crate::prefix::Cmd::OpenProject, cx)?;
            Some(key_hint(&[SharedString::from(key)], name))
        });
        let glyph = if self.mode == Mode::Windows {
            Icon::Search
        } else if remote_host.is_some() {
            Icon::Server
        } else {
            Icon::Repo
        };
        let host_chip = machine.map(|(glyph, name)| {
            div()
                .id("chooser-machine")
                .children(crate::dev_control::maybe_target(|| "picker-machine"))
                .flex_none()
                .max_w(style::r(220.))
                .h(style::r(22.))
                .px(style::r(8.))
                .flex()
                .items_center()
                .gap(style::r(6.))
                .rounded(style::radius::R6)
                .bg(style::panel_low())
                .border_1()
                .border_color(style::border())
                .ty(style::ty::LABEL)
                .text_color(style::text2())
                .child(crate::icons::icon(glyph, style::icon::I12).text_color(style::muted()))
                .child(div().min_w_0().truncate().child(name))
                .when_some(next_machine, |d, (_, next)| {
                    d.cursor_pointer()
                        .hover(|s| s.bg(style::hover()).text_color(style::text()))
                        .tooltip(move |_, cx| {
                            crate::tooltip::command(
                                format!("Switch to {next}"),
                                crate::prefix::Cmd::OpenProject,
                                cx,
                            )
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, _, cx| this.switch_machine(cx)))
                })
                .into_any_element()
        });
        let trailing = host_chip.or_else(|| {
            self.scopes.as_ref().map(|scopes| {
                let this = cx.entity().downgrade();
                crate::switcher::all_profiles_toggle(
                    "chooser-all-profiles",
                    scopes.everywhere,
                    move |window, cx| {
                        let _ = this.update(cx, |this, cx| {
                            let query = this.query.read(cx).focus_handle(cx);
                            window.focus(&query, cx);
                            this.toggle_profiles(cx);
                        });
                    },
                )
                .into_any_element()
            })
        });
        crate::sheet::modal_shell(
            crate::sheet::ModalShell {
                backdrop_id: "chooser-backdrop".into(),
                panel_id: "chooser".into(),
                key_context: KEY_CONTEXT,
                focus: &self.focus,
                width: style::r(760.),
                align: crate::sheet::ModalAlign::Top(0.13),
                clip: true,
                stop_panel_click: true,
                in_place: self.in_place,
            },
            window,
            |panel| {
                panel
                    .child(crate::sheet::picker_header(
                        glyph,
                        self.query.clone().into_any_element(),
                        trailing,
                    ))
                    .children(note.map(|note| {
                        div()
                            .debug_selector(|| "chooser-note".to_owned())
                            .flex_none()
                            .px(style::r(16.))
                            .py(style::r(8.))
                            .border_t_1()
                            .border_color(style::border())
                            .flex()
                            .items_center()
                            .gap(style::r(8.))
                            .ty(style::ty::LABEL)
                            .text_color(if note.done {
                                style::text2()
                            } else {
                                style::muted()
                            })
                            .when(note.done, |d| {
                                d.child(
                                    crate::icons::icon(Icon::Check, style::icon::I13)
                                        .text_color(style::run()),
                                )
                            })
                            .child(SharedString::from(note.text))
                    }))
                    .children(unmade.map(|e| {
                        div()
                            .debug_selector(|| "chooser-unmade".to_owned())
                            .flex_none()
                            .px(style::r(16.))
                            .py(style::r(8.))
                            .border_t_1()
                            .border_color(style::border())
                            .child(crate::sheet::inline_error(&e))
                    }))
                    .child(
                        div()
                            .id("chooser-list")
                            .track_scroll(&self.scroll)
                            .max_h(max_h)
                            .overflow_y_scroll()
                            .p(style::r(6.))
                            .flex()
                            .flex_col()
                            .gap(style::r(2.))
                            .border_t_1()
                            .border_color(style::border())
                            .children(explained.map(|(title, text)| {
                                div()
                                    .debug_selector(|| "chooser-explain".to_owned())
                                    .children(crate::dev_control::maybe_target(|| "picker-explain"))
                                    .flex_none()
                                    .px(style::r(10.))
                                    .pt(style::r(8.))
                                    .pb(style::r(10.))
                                    .flex()
                                    .flex_col()
                                    .gap(style::r(3.))
                                    .child(
                                        div()
                                            .ty(style::ty::UI)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(style::text())
                                            .child(title),
                                    )
                                    .child(
                                        div()
                                            .ty(style::ty::LABEL)
                                            .text_color(style::muted())
                                            .child(SharedString::from(text)),
                                    )
                            }))
                            .when(none && !has_explained && !(checking && !loading), |d| {
                                let (selector, text) = if loading {
                                    ("chooser-loading", "Loading projects…")
                                } else {
                                    ("chooser-empty", empty)
                                };
                                // In the picker, the way on from no match.
                                let then = (self.picker.is_some() && !loading && actions_only)
                                    .then_some("Type a path, or choose Open folder…");
                                d.child(
                                    div()
                                        .debug_selector(move || selector.to_owned())
                                        .px(style::r(14.))
                                        .py(style::r(if then.is_some() { 10. } else { 18. }))
                                        .ty(style::ty::LABEL)
                                        .text_color(style::faint())
                                        .child(text)
                                        .children(then.map(|then| {
                                            div().text_color(style::muted()).child(then)
                                        })),
                                )
                            })
                            .children(rows)
                            .children(trouble.map(|trouble| {
                                div()
                                    .id("picker-root-trouble")
                                    .debug_selector(|| "chooser-root-trouble".to_owned())
                                    .children(crate::dev_control::maybe_target(
                                        || "picker-root-trouble",
                                    ))
                                    .mt(style::r(4.))
                                    .px(style::r(10.))
                                    .py(style::r(6.))
                                    .flex()
                                    .items_center()
                                    .gap(style::r(7.))
                                    .rounded(style::radius::R6)
                                    .cursor_pointer()
                                    .tinted()
                                    .ty(style::ty::CAPTION)
                                    .text_color(style::faint())
                                    .child(
                                        crate::icons::icon(Icon::Warn, style::icon::I12)
                                            .text_color(style::wait()),
                                    )
                                    .child(SharedString::from(trouble))
                                    .child(div().text_color(style::muted()).child("Project roots…"))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        cx.emit(ChooserEvent::ProjectRoots)
                                    }))
                            }))
                            .children(error.map(|e| {
                                div()
                                    .px(style::r(10.))
                                    .py(style::r(8.))
                                    .ty(style::ty::CAPTION)
                                    .text_color(style::faint())
                                    .child(SharedString::from(format!(
                                        "Repositories under the project roots aren't listed: {e}"
                                    )))
                            }))
                            .child(chasm_ui::scroll_edges::scroll_edges(
                                "chooser-edges",
                                &self.scroll,
                            )),
                    )
                    .child(
                        crate::sheet::picker_footer()
                            .child(key_hint(&["↑", "↓"], "choose"))
                            .children(enter.map(|enter| key_hint(&["↵"], enter)))
                            .children(other.map(|other| {
                                key_hint(chasm_editor::by_platform!(&["⌘↵"], &["Ctrl+↵"]), other)
                            }))
                            .when(self.picker.is_some(), |d| {
                                d.child(key_hint(&["⇥"], "complete path"))
                            })
                            .children(profiles_hint)
                            .children(machine_hint)
                            .child(div().flex_1())
                            .child(key_hint(&["esc"], "close")),
                    )
                    .into_any_element()
            },
        )
        .on_action(cx.listener(|this, _: &Next, _, cx| this.step(1, cx)))
        .on_action(cx.listener(|this, _: &Previous, _, cx| this.step(-1, cx)))
        .on_action(cx.listener(|this, _: &Confirm, window, cx| {
            this.choose(this.selected, false, Some("enter"), window, cx)
        }))
        .on_action(cx.listener(|this, _: &ConfirmOther, window, cx| {
            this.choose(this.selected, true, Some("enter"), window, cx)
        }))
        .on_action(cx.listener(|this, _: &Dismiss, _, cx| this.dismiss(Some("escape"), cx)))
        .on_action(cx.listener(|this, _: &Complete, window, cx| this.complete(window, cx)))
        .on_action(cx.listener(|this, _: &ToggleProfiles, _, cx| this.toggle_profiles(cx)))
        .on_action(cx.listener(|this, _: &NextMachine, _, cx| this.switch_machine(cx)))
        .when(settling, |d| d.opacity(0.))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| this.dismiss(None, cx)),
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {

    use chasm_model::PaneId;
    use chasm_protocol::layout::{
        Binding, LayoutRev, Node, Window as LayoutWindow, WorktreeLayout,
    };
    use chasm_protocol::{ProjectId, ProjectRow, Row as IndexRow, WorktreeRow};

    use super::*;

    fn ulid<T: std::str::FromStr>(n: u16) -> T
    where
        T::Err: std::fmt::Debug,
    {
        format!("01JEB6Q8Z3M4N5P6Q7R8S9T{n:03}").parse().unwrap()
    }

    fn wt(path: &str) -> WorktreeRef {
        WorktreeRef {
            project: ProjectId("p".into()),
            path: path.into(),
        }
    }

    fn base_rows() -> Vec<IndexRow> {
        let worktree = |path: &str, branch: &str, main: bool| {
            IndexRow::Worktree(WorktreeRow {
                project: ProjectId("p".into()),
                path: path.into(),
                branch: Some(branch.into()),
                head: None,
                main,
                base: None,
                locked: false,
                prunable: false,
                diff: None,
                uncommitted: None,
                commits: 0,
                committed_ms: None,
                created_ms: None,
                upstream: None,
                // feat-login has a pull request open.
                pr: (branch == "feat-login").then(|| PullRequest {
                    number: 482,
                    url: "https://example.com/482".into(),
                    state: chasm_protocol::PrState::Open,
                    checks: None,
                    review: None,
                    head_sha: None,
                    base: None,
                    ..Default::default()
                }),
                issue: None,
            })
        };
        vec![
            IndexRow::Project(ProjectRow {
                former: Vec::new(),
                worktrees_unread: false,
                muted: false,
                env_hint_hidden: false,
                images_unread: false,
                profile: None,
                id: ProjectId("p".into()),
                name: "acme".into(),
                renamed: None,
                root: "/a".into(),
                common_git_dir: Some("/a/.git".into()),
                kind: Default::default(),
                last_harness: None,
                icon: None,
                images: Vec::new(),
                github: None,
            }),
            worktree("/a", "main", true),
            worktree("/b", "feat-login", false),
            worktree("/c", "fix-crash", false),
        ]
    }

    fn model() -> SidebarModel {
        SidebarModel::build_placed(&base_rows())
    }

    fn window(n: u16, name: &str) -> LayoutWindow {
        let pane: PaneId = ulid(300 + n);
        LayoutWindow {
            id: ulid(200 + n),
            name: Some(name.into()),
            root: Node::leaf(
                pane,
                Binding::Terminal {
                    terminal: ulid(500 + n),
                },
            ),
            selected: pane,
            zoomed: false,
        }
    }

    /// /a with tabs "server" and "logs", the second active; /b and /c
    /// have none.
    fn view() -> WorkspaceView {
        let mut layout = WorktreeLayout::new(wt("/a"), LayoutRev(1));
        layout.windows = vec![window(1, "server"), window(2, "logs")];
        layout.active = Some(ulid(202));
        WorkspaceView {
            sidebar_projects: Vec::new(),
            profile: None,
            ui_state: None,
            display: None,
            config: None,
            layouts: [(wt("/a"), layout)].into_iter().collect(),
            selection: None,
        }
    }

    /// Where a user without visits is.
    fn place<'a>(view: Option<&'a WorkspaceView>, worktree: Option<&'a WorktreeRef>) -> Place<'a> {
        static NONE: std::sync::LazyLock<Visits> = std::sync::LazyLock::new(Visits::default);
        Place {
            view,
            worktree,
            project: worktree.map(|w| &w.project),
            visits: &NONE,
        }
    }

    /// The titles of the rows shown, but for the picker's actions.
    fn titles(rows: &[Row], shown: &[usize]) -> Vec<String> {
        (shown.iter())
            .filter(|ix| !rows[**ix].target.is_action())
            .map(|ix| rows[*ix].title.clone())
            .collect()
    }

    #[test]
    fn lists_every_worktree_with_its_tabs() {
        let view = view();
        let rows = window_rows(&model(), place(Some(&view), Some(&wt("/a"))));
        let all: Vec<usize> = (0..rows.len()).collect();
        assert_eq!(
            titles(&rows, &all),
            ["main", "server", "logs", "feat-login", "fix-crash"]
        );
        assert_eq!(rows[1].target, Target::Tab(wt("/a"), ulid(201)));
        assert_eq!(rows[2].number, Some(2));
        // The active tab of the shown worktree is current.
        let current: Vec<bool> = rows.iter().map(|r| r.current).collect();
        assert_eq!(current, [false, false, true, false, false]);
        // A worktree without tabs is listed, and says so.
        assert_eq!(rows[3].target, Target::Worktree(wt("/b")));
        assert_eq!(rows[3].tabs, Some(0));
        // A worktree's row carries its pull request; its tabs' don't.
        let prs: Vec<Option<u64>> = rows
            .iter()
            .map(|r| r.pr.as_ref().map(|p| p.number))
            .collect();
        assert_eq!(prs, [None, None, None, Some(482), None]);
    }

    #[test]
    fn lists_worktrees_before_the_workspace_arrives() {
        let rows = window_rows(&model(), place(None, None));
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|r| matches!(r.target, Target::Worktree(_))));
    }

    #[test]
    fn filters_by_every_word_in_any_case() {
        let view = view();
        let rows = window_rows(&model(), place(Some(&view), None));
        assert_eq!(titles(&rows, &filter(&rows, "")).len(), rows.len());
        assert_eq!(titles(&rows, &filter(&rows, "LOGS")), ["logs"]);
        // A tab matches by its worktree's branch and project too.
        assert_eq!(
            titles(&rows, &filter(&rows, "acme main")),
            ["main", "server", "logs"]
        );
        assert_eq!(titles(&rows, &filter(&rows, "fix")), ["fix-crash"]);
        // By path.
        assert_eq!(titles(&rows, &filter(&rows, "/b")), ["feat-login"]);
        assert!(filter(&rows, "nothing").is_empty());
    }

    #[test]
    fn the_window_chooser_matches_names_across_separators() {
        let view = view();
        let rows = window_rows(&model(), place(Some(&view), None));
        let found = |q: &str| titles(&rows, &grouped(&rows, q));
        assert_eq!(found("featlogin"), ["feat-login"]);
        assert_eq!(found("FIXCRASH"), ["fix-crash"]);
        // A worktree named by the query comes before its tabs, which
        // match by its branch.
        assert_eq!(found("main")[0], "main");
        assert!(found("acme main").starts_with(&["main".to_owned()]));
        // A name's word starts beat letters inside other words.
        assert_eq!(found("fc")[0], "fix-crash");
        assert!(found("nothing").is_empty());
        // Nothing typed lists every row in order.
        assert_eq!(grouped(&rows, ""), filter(&rows, ""));
    }

    /// The rows [`group`] lists for `query`, by index.
    fn grouped(rows: &[Row], query: &str) -> Vec<usize> {
        group(rows, query).0.iter().map(|h| h.row).collect()
    }

    /// The window chooser's rows of two projects: "aven", whose
    /// macos-test-speed worktree has a tab "Rotate keys", and whose main
    /// one has "Troubleshooting Vault"; then "scratch", whose main
    /// worktree is in ~/code/test-repo, with a tab "Contest notes".
    fn search_rows() -> Vec<Row> {
        let worktree = |project: &str, path: &str, branch: &str| Row {
            target: Target::Worktree(wt(path)),
            project: project.into(),
            title: branch.into(),
            path: path.into(),
            ..Row::default()
        };
        let tab = |project: &str, path: &str, n: u16, name: &str| Row {
            target: Target::Tab(wt(path), ulid(n)),
            project: project.into(),
            title: name.into(),
            path: path.into(),
            ..Row::default()
        };
        vec![
            worktree("aven", "~/code/aven", "main"),
            tab("aven", "~/code/aven", 1, "Troubleshooting Vault"),
            worktree(
                "aven",
                "~/code/aven__worktrees/macos-test-speed",
                "macos-test-speed",
            ),
            tab(
                "aven",
                "~/code/aven__worktrees/macos-test-speed",
                2,
                "Rotate keys",
            ),
            worktree("scratch", "~/code/test-repo", "main"),
            tab("scratch", "~/code/test-repo", 3, "Contest notes"),
        ]
    }

    #[test]
    fn a_query_keeps_matches_under_their_projects_best_first() {
        let rows = search_rows();
        let found = |q: &str| titles(&rows, &grouped(&rows, q));
        // Each project's matches stay under it; a matching tab keeps its
        // worktree above it, as context when it doesn't match itself.
        let (hits, best) = group(&rows, "contest");
        assert_eq!(
            titles(&rows, &hits.iter().map(|h| h.row).collect::<Vec<_>>()),
            ["main", "Contest notes"]
        );
        assert_eq!(
            hits.iter().map(|h| h.context).collect::<Vec<_>>(),
            [true, false]
        );
        // The best match is highlighted first, not its worktree.
        assert_eq!(best, 1);
        // A project's name lists all of it.
        assert_eq!(found("scratch"), ["main", "Contest notes"]);
        // A tab matches by its worktree's branch too.
        assert_eq!(found("macos rotate"), ["macos-test-speed", "Rotate keys"]);
        // The project with the best match leads.
        assert_eq!(found("rotate")[0], "macos-test-speed");
        let (hits, _) = group(&rows, "notes");
        assert_eq!(rows[hits[0].row].project, "scratch");
    }

    #[test]
    fn runs_and_word_starts_rank_over_scattered_matches_which_drop_out() {
        let rows = search_rows();
        let (hits, best) = group(&rows, "test");
        let listed: Vec<(&str, &str, bool)> = (hits.iter())
            .map(|h| {
                (
                    rows[h.row].project.as_str(),
                    rows[h.row].title.as_str(),
                    h.context,
                )
            })
            .collect();
        // "macos-test-speed" by its name beats ~/code/test-repo by its
        // path, which beats "Contest" inside a word. "Troubleshooting
        // Vault" only has the letters scattered: left out. "Rotate keys"
        // matches by its worktree's branch.
        assert_eq!(
            listed,
            [
                ("aven", "macos-test-speed", false),
                ("aven", "Rotate keys", false),
                ("scratch", "main", false),
                ("scratch", "Contest notes", false),
            ]
        );
        assert_eq!(best, 0);
        // With nothing better, scattered matches are listed.
        assert_eq!(
            titles(&rows, &grouped(&rows, "tbvt")),
            ["main", "Troubleshooting Vault"]
        );
    }

    #[test]
    fn hits_mark_the_characters_matched() {
        let rows = search_rows();
        let (hits, _) = group(&rows, "test");
        // The run starting a word in the name.
        assert_eq!(hits[0].title, [6, 7, 8, 9]);
        assert!(hits[0].path.is_empty());
        // A tab found by its branch marks nothing of its name.
        assert!(hits[1].title.is_empty());
        // Found by its path: marked there, its branch not.
        assert!(hits[2].title.is_empty());
        assert_eq!(hits[2].path, [7, 8, 9, 10]);
        // Inside a word, though its path matches better.
        assert_eq!(hits[3].title, [3, 4, 5, 6]);
        // The heading marks its project's name, for each word in it; a
        // context row marks nothing of its own.
        let (hits, _) = group(&rows, "av rot");
        assert_eq!(hits[0].project, [0, 1]);
        assert!(hits[0].context && hits[0].title.is_empty());
        assert_eq!(hits[1].title, [0, 1, 2]);
    }

    #[test]
    fn every_profile_s_rows_list_the_profile_shown_s_first_and_say_whose_the_rest_are() {
        use crate::sidebar::model::tests::{of, profile_row, project, worktree};
        use chasm_protocol::{DaemonPhase, DaemonRow};
        let rows = vec![
            IndexRow::Daemon(DaemonRow {
                profiles: vec![
                    profile_row("work", "Work"),
                    profile_row("home", "Home"),
                    profile_row("play", "Play"),
                ],
                phase: DaemonPhase::Ready {},
                harnesses: vec![],
                usage: vec![],
                plugin_problem: None,
                disk_full: false,
            }),
            of("work", project("w", "Job", "/w")),
            worktree("w", "/w", Some("main"), true),
            of("home", project("h", "Hobby", "/h")),
            worktree("h", "/h", Some("main"), true),
            worktree("h", "/h2", Some("side"), false),
            project("n", "Loose", "/n"),
            worktree("n", "/n", Some("main"), true),
        ];
        let all = SidebarModel::build_placed(&rows);
        let rows = every_profile_rows(&all, "home", place(None, None));
        let listed: Vec<(&str, &str, Option<&str>)> = (rows.iter())
            .map(|r| (r.project.as_str(), r.title.as_str(), r.profile.as_deref()))
            .collect();
        // Home's and the project of none, then work's, saying it is.
        assert_eq!(
            listed,
            [
                ("Hobby", "main", None),
                ("Hobby", "side", None),
                ("Loose", "main", None),
                ("Job", "main", Some("work")),
            ]
        );
        // A search finds another profile's worktree as it does the shown's.
        assert_eq!(titles(&rows, &grouped(&rows, "job")), ["main"]);
        assert_eq!(
            rows[grouped(&rows, "job")[0]].profile.as_deref(),
            Some("work")
        );
    }

    /// A project's profile, id and worktrees, each its branch, at
    /// `/<id>/<branch>`, and when an agent was last active in it, 0 for
    /// never.
    type Used<'a> = (&'a str, &'a str, &'a [(&'a str, u8)]);

    fn used_model(projects: &[Used]) -> SidebarModel {
        use crate::sidebar::model::tests::{of, profile_row, project, session, worktree};
        use chasm_protocol::{DaemonPhase, DaemonRow, SessionStatus};
        let mut rows = vec![IndexRow::Daemon(DaemonRow {
            profiles: vec![profile_row("home", "Home"), profile_row("work", "Work")],
            phase: DaemonPhase::Ready {},
            harnesses: vec![],
            usage: vec![],
            plugin_problem: None,
            disk_full: false,
        })];
        for (profile, id, worktrees) in projects {
            rows.push(of(profile, project(id, id, &format!("/{id}/main"))));
            for (branch, active) in *worktrees {
                let path = format!("/{id}/{branch}");
                rows.push(worktree(id, &path, Some(branch), *branch == "main"));
                if *active > 0 {
                    let status = SessionStatus::Idle {};
                    rows.push(of(profile, session(*active, &path, Some(id), status)));
                }
            }
        }
        SidebarModel::build_placed(&rows)
    }

    /// Visits to `(project, branch, at)`.
    fn visited(visits: &[(&str, &str, i64)]) -> Visits {
        let mut all = Visits::default();
        for (project, branch, at) in visits {
            let path = format!("/{project}/{branch}");
            all.record(None, &ProjectId((*project).into()), Some(path), None, *at);
        }
        all
    }

    /// The paths listed for `query`, the best match's first of all.
    fn paths(rows: &[Row], query: &str) -> (String, Vec<String>) {
        let (hits, best) = group(rows, query);
        let path = |h: &Hit| rows[h.row].path.clone();
        (path(&hits[best]), hits.iter().map(path).collect())
    }

    #[test]
    fn equal_matches_list_the_most_recently_used_project_first() {
        let main: &[(&str, u8)] = &[("main", 0)];
        let model = used_model(&[
            ("home", "aquarium", main),
            ("home", "aven", &[("main", 50)]),
            ("home", "beacon", main),
            ("home", "chasm", main),
            ("home", "domain", main),
            ("home", "ember", &[("main", 90)]),
        ]);
        // chasm is shown, since long ago by its stored time.
        let visits = visited(&[("chasm", "main", 1), ("beacon", "main", 10)]);
        let shown = WorktreeRef {
            project: ProjectId("chasm".into()),
            path: "/chasm/main".into(),
        };
        let at = Place {
            visits: &visits,
            ..place(None, Some(&shown))
        };
        let rows = window_rows(&model, at);
        let (best, listed) = paths(&rows, "main");
        assert_eq!(best, "/chasm/main");
        // The shown, the visited, those with agents, then the rows' order.
        assert_eq!(
            listed,
            [
                "/chasm/main",
                "/beacon/main",
                "/ember/main",
                "/aven/main",
                "/aquarium/main",
                "/domain/main",
            ]
        );
        // A better match beats a more recent one.
        assert_eq!(paths(&rows, "aquarium").0, "/aquarium/main");
        // Nothing typed keeps the rows' order.
        let (hits, best) = group(&rows, "");
        assert_eq!(best, 0);
        assert!(hits.iter().map(|h| h.row).eq(0..rows.len()));
        assert_eq!(rows[0].path, "/aquarium/main");
        // An agent outside every worktree shows its project too.
        let at = Place {
            worktree: None,
            ..at
        };
        assert_eq!(paths(&window_rows(&model, at), "main").0, "/chasm/main");
    }

    #[test]
    fn a_better_match_beats_a_more_recent_one() {
        let model = used_model(&[
            ("home", "a", &[("main", 0), ("maintenance", 0)]),
            ("home", "b", &[("maintenance", 90)]),
        ]);
        let visits = visited(&[("a", "maintenance", 1), ("b", "maintenance", 9)]);
        let at = Place {
            visits: &visits,
            ..place(None, None)
        };
        let (best, listed) = paths(&window_rows(&model, at), "main");
        assert_eq!(best, "/a/main");
        assert_eq!(listed, ["/a/main", "/a/maintenance", "/b/maintenance"]);
    }

    #[test]
    fn equal_matches_in_a_project_list_the_most_recently_used_worktree_first() {
        let model = used_model(&[(
            "home",
            "p",
            &[
                ("fix-a", 0),
                ("fix-b", 5),
                ("fix-c", 90),
                ("fix-d", 0),
                ("fix-e", 0),
            ],
        )]);
        let visits = visited(&[("p", "fix-d", 1)]);
        let at = Place {
            visits: &visits,
            ..place(None, None)
        };
        let found = |at| paths(&window_rows(&model, at), "fix");
        let last = ["/p/fix-d", "/p/fix-c", "/p/fix-b", "/p/fix-a", "/p/fix-e"];
        assert_eq!(
            found(at),
            (last[0].to_owned(), last.map(str::to_owned).into())
        );
        // The one shown comes before it.
        let shown = wt("/p/fix-e");
        let at = Place {
            worktree: Some(&shown),
            ..at
        };
        assert_eq!(found(at).1[..3], ["/p/fix-e", "/p/fix-d", "/p/fix-c"]);
    }

    #[test]
    fn equal_matches_list_the_profile_shown_s_projects_first() {
        let model = used_model(&[
            ("home", "a", &[("main", 0)]),
            ("home", "b", &[("main", 3)]),
            ("work", "v", &[("main", 0)]),
            ("work", "w", &[("main", 80)]),
            ("work", "x", &[("main", 90)]),
        ]);
        // A visit to a project since moved to another profile isn't used.
        let visits = visited(&[("a", "main", 5), ("v", "main", 99)]);
        let at = Place {
            visits: &visits,
            ..place(None, None)
        };
        let rows = every_profile_rows(&model, "home", at);
        assert_eq!(
            paths(&rows, "main").1,
            ["/a/main", "/b/main", "/x/main", "/w/main", "/v/main"]
        );
        // A better match of another profile still leads.
        assert_eq!(paths(&rows, "x").0, "/x/main");
    }

    /// The window chooser of a profile shown with more windows than fit,
    /// what the window shows near its end, and another profile's after
    /// them in every profile's list.
    fn open_scoped(
        cx: &mut gpui::TestAppContext,
    ) -> (Entity<Chooser>, &mut gpui::VisualTestContext) {
        let rows = |project: &str, n: usize, profile: Option<&str>| {
            (0..n)
                .map(|i| Row {
                    target: Target::Worktree(wt(&format!("/{project}/{i}"))),
                    project: project.to_owned(),
                    title: format!("{project}-{i}"),
                    profile: profile.map(str::to_owned),
                    ..Row::default()
                })
                .collect::<Vec<_>>()
        };
        let mut local = [rows("a", 20, None), rows("b", 20, None)].concat();
        local[36].current = true;
        let other = [local.clone(), rows("w", 30, Some("work"))].concat();
        let (chooser, cx) = cx.add_window_view(|window, cx| {
            let scopes = Scopes {
                all: Rc::new(SidebarModel::build_placed(&[])),
                shown: "home".into(),
                other,
                everywhere: false,
            };
            Chooser::windows(local, Some(scopes), window, cx)
        });
        cx.run_until_parked();
        (chooser, cx)
    }

    #[gpui::test]
    fn toggling_every_profile_s_windows_leaves_the_list_where_it_is(cx: &mut gpui::TestAppContext) {
        setup(cx);
        let (chooser, cx) = open_scoped(cx);
        // Drawn a few frames, as the window would be.
        let state = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..3 {
                cx.update(|window, _| window.refresh());
                cx.run_until_parked();
            }
            chooser.read_with(cx, |c, _| c.view_state())
        };
        let toggle = |cx: &mut gpui::VisualTestContext| {
            chooser.update(cx, |c, cx| c.toggle_profiles(cx));
        };
        // It opens scrolled to what the window shows, highlighted.
        let opened = state(cx);
        assert_eq!(opened.0, Some(Target::Worktree(wt("/b/16"))));
        assert!(opened.1.y < gpui::px(0.), "scrolled to it: {:?}", opened.1);
        // Every profile's list keeps both: the rows above stay put.
        toggle(cx);
        assert_eq!(state(cx), opened);
        assert!(chooser.read_with(cx, |c, _| c.everywhere()));
        // Moved on to another profile's row, back to the profile shown's
        // list as it was.
        chooser.update(cx, |c, cx| c.step(10, cx));
        let away = state(cx);
        assert_eq!(away.0, Some(Target::Worktree(wt("/w/6"))));
        assert_ne!(away.1, opened.1);
        toggle(cx);
        assert_eq!(state(cx), opened);
        // A row of the profile shown's stays highlighted either way.
        chooser.update(cx, |c, cx| c.step(-3, cx));
        let moved = state(cx);
        toggle(cx);
        assert_eq!(state(cx), moved);
        toggle(cx);
        assert_eq!(state(cx), moved);
    }

    fn repo(path: &str, project: Option<&str>, last: Option<i64>) -> Repo {
        Repo {
            path: path.into(),
            name: crate::paths::basename(path).into(),
            kind: Default::default(),
            project: project.map(|p| ProjectId(p.into())),
            root: Some("/code".into()),
            last: last.map(|at_ms| chasm_protocol::RepoUse {
                harness: chasm_protocol::Harness::Claude,
                at_ms,
            }),
            profile: None,
        }
    }

    fn row_texts(rows: &[Row], shown: &[usize]) -> Vec<(String, String, Option<String>)> {
        shown
            .iter()
            .map(|ix| {
                let r = &rows[*ix];
                (r.project.clone(), r.title.clone(), r.tag.clone())
            })
            .collect()
    }

    const DAY: i64 = 86_400_000;

    #[test]
    fn picker_lists_recent_projects_then_repositories_by_name() {
        let mut rows: Vec<IndexRow> = Vec::new();
        let model = model();
        // Before chasmd answers: the registered projects, used or not.
        let before = project_rows(&model, None, None, "", &[], 10 * DAY);
        let all = filter(&before, "");
        assert_eq!(
            row_texts(&before, &all),
            [("Projects".into(), "acme".into(), None)]
        );
        // acme's main worktree is where its row opens a shell.
        assert_eq!(before[0].target, Target::NewShell(wt("/a")));

        let repos = [
            repo("/a", Some("p"), Some(9 * DAY)),
            repo("/code/zeta", None, None),
            repo("/code/beta", None, None),
            repo("/code/consult", None, Some(5 * DAY)),
        ];
        let after = project_rows(&model, Some(&repos), None, "", &[], 10 * DAY);
        let shown = filter(&after, "");
        assert_eq!(
            row_texts(&after, &shown),
            [
                (
                    "Recent".into(),
                    "acme".into(),
                    Some("Claude · 1d ago".into())
                ),
                (
                    "Recent".into(),
                    "consult".into(),
                    Some("Claude · 5d ago".into())
                ),
                ("In /code".into(), "beta".into(), None),
                ("In /code".into(), "zeta".into(), None),
            ]
        );
        assert_eq!(
            after[shown[1]].target,
            Target::OpenRepo("/code/consult".into())
        );
        // A project's other worktrees are listed once something is typed.
        let typed = filter(&after, "acme");
        assert_eq!(
            typed
                .iter()
                .map(|ix| after[*ix].title.as_str())
                .collect::<Vec<_>>(),
            ["acme", "feat-login", "fix-crash"]
        );
        assert_eq!(after[typed[1]].target, Target::NewShell(wt("/b")));
        // A worktree's row carries its pull request; the project's doesn't.
        assert_eq!(after[typed[1]].pr.as_ref().map(|p| p.number), Some(482));
        assert!(after[typed[0]].pr.is_none() && after[typed[2]].pr.is_none());

        // A registered project chasmd doesn't list, its root gone, isn't
        // offered.
        let gone = project_rows(&model, Some(&repos[1..]), None, "", &[], 10 * DAY);
        assert!(gone.iter().all(|r| r.title != "acme"));

        // Chasm's own use counts, and live work leads.
        rows.extend(base_rows());
        rows.push(IndexRow::Session(chasm_protocol::SessionSummary {
            parent: None,
            side_chat_of: None,
            profile: String::new(),
            harness: chasm_protocol::Harness::Claude,
            approvals: Default::default(),
            model: None,
            mode: None,
            effort: None,
            defaults: None,
            run_approvals: None,
            id: ulid(900),
            cwd: "/a".into(),
            project: Some(ProjectId("p".into())),
            worktree: None,
            title: None,
            status: chasm_protocol::SessionStatus::Idle {},
            clock: None,
            effective_attention: None,
            disposition: None,
            stop: None,
            usage_limit: None,
            unseen: false,
            completed: false,
            last_turn_failed: false,
            draft_preview: None,
            queued: 0,
            armed: None,
            unprompted: false,
            background: None,
            subagents: Vec::new(),
            open_request: None,
            open_request_ids: Vec::new(),
            created_ms: DAY,
            last_activity_ms: DAY,
        }));
        let busy = SidebarModel::build_placed(&rows);
        let live = project_rows(&busy, Some(&repos), None, "", &[], 10 * DAY);
        assert_eq!(live[0].title, "acme");
        assert_eq!(live[0].tag.as_deref(), Some("1 live"));
        assert!(live[0].live);
    }

    #[test]
    fn picker_lists_the_profile_shown_s_repositories_and_those_of_none() {
        let mut repos = [
            repo("/code/app", None, Some(3 * DAY)),
            repo("/work/api", None, Some(2 * DAY)),
            repo("/tmp/tool", None, None),
        ];
        repos[0].profile = Some("personal".into());
        repos[1].profile = Some("work".into());
        let names = |profile| {
            let rows = project_rows(&model(), Some(&repos), profile, "", &[], 10 * DAY);
            let mut names = titles(&rows, &rank(&rows, ""));
            names.retain(|n| ["app", "api", "tool"].contains(&n.as_str()));
            names
        };
        assert_eq!(names(Some("work")), ["api", "tool"]);
        assert_eq!(names(Some("personal")), ["app", "tool"]);
        assert_eq!(names(None), ["app", "api", "tool"]);
    }

    #[cfg(windows)]
    #[test]
    fn picker_matches_mixed_separators() {
        let repos = [repo(r"C:\code\cloud", None, None)];
        let rows = project_rows(&model(), Some(&repos), None, "", &[], 10 * DAY);
        assert_eq!(titles(&rows, &rank(&rows, "C:/code/cloud")), ["cloud"]);
    }

    #[test]
    fn picker_matches_names_fuzzily_best_first() {
        let repos = [
            repo("/code/clap-utils", None, Some(5 * DAY)),
            repo("/code/claude-code", None, None),
            repo("/code/claude-history", None, None),
            repo("/code/cloud", None, None),
        ];
        let rows = project_rows(&model(), Some(&repos), None, "", &[], 10 * DAY);
        let found = |q: &str| titles(&rows, &rank(&rows, q));
        // Separators skipped; the closest match first.
        assert_eq!(found("claudehi"), ["claude-history"]);
        assert_eq!(found("claude")[..2], ["claude-code", "claude-history"]);
        assert_eq!(found("chist"), ["claude-history"]);
        // A whole name beats a scattered match, recency aside.
        assert_eq!(found("cloud")[0], "cloud");
        // Every word matches.
        assert_eq!(found("cl hist"), ["claude-history"]);
        // By path, as typed, or completed with a slash.
        assert_eq!(found("/code/cloud"), ["cloud"]);
        assert_eq!(found("/code/cloud/"), ["cloud"]);
        // A name match before one in the path alone.
        assert_eq!(found("code")[0], "claude-code");
        // The name isn't matched twice over.
        assert_eq!(found("cc"), ["claude-code"]);
        assert!(found("zzz").is_empty());
        // No query: every row, in the sections' order.
        assert_eq!(rank(&rows, " "), filter(&rows, ""));
    }

    #[test]
    fn picker_puts_the_name_typed_first_then_prefixes_shortest_first() {
        const NOW: i64 = 200 * DAY;
        let repos = [
            // Used long ago, and a longer name whose word boundaries the
            // query's last letter could land on.
            repo("/code/acme-agent-temp-copy", None, Some(31 * DAY)),
            repo("/code/acme-agent-dev-track-main", None, None),
            repo("/code/acme-agent", None, Some(NOW - DAY / 100)),
            repo("/code/acme-agent-dev", None, Some(NOW - 9 * DAY)),
            repo("/code/acme-agent-sandbox", None, Some(NOW - 13 * DAY)),
            repo("/code/ds-acme-agent", None, None),
        ];
        let rows = project_rows(&model(), Some(&repos), None, "", &[], NOW);
        let found = |q: &str| titles(&rows, &rank(&rows, q));
        let expected = [
            "acme-agent",
            "acme-agent-dev",
            "acme-agent-sandbox",
            "acme-agent-temp-copy",
            "acme-agent-dev-track-main",
            "ds-acme-agent",
        ];
        // Separators, and case, aside.
        for q in ["acmeagent", "acme-agent", "ACME_agent", "acme.agent"] {
            assert_eq!(found(q), expected, "{q}");
        }
        assert_eq!(found("acmeag"), expected);
    }

    #[test]
    fn picker_breaks_near_ties_by_recency() {
        const NOW: i64 = 200 * DAY;
        let repos = [
            repo("/code/old-widget-tools", None, Some(DAY)),
            repo("/code/new-widget-kit", None, Some(NOW - DAY)),
        ];
        let rows = project_rows(&model(), Some(&repos), None, "", &[], NOW);
        let found = |q: &str| titles(&rows, &rank(&rows, q));
        // Both match "widget" mid-name; the stale one's longer tail
        // doesn't make it the better match.
        assert_eq!(found("widget"), ["new-widget-kit", "old-widget-tools"]);
        // A prefix still beats recency.
        assert_eq!(found("old"), ["old-widget-tools"]);
        // As does a clearly better match: both letters at word starts.
        assert_eq!(found("wt")[0], "old-widget-tools");
    }

    #[test]
    fn picker_lists_folder_projects_by_their_folder_and_home_last_or_for_tilde() {
        let home = crate::paths::home_dir().unwrap();
        let home = home.to_str().unwrap();
        let folder = |path: &str, name: &str, kind| Repo {
            name: name.into(),
            kind,
            root: None,
            ..repo(path, None, None)
        };
        let repos = [
            folder(home, "Home", ProjectKind::Home),
            repo("/code/zeta", None, None),
            folder("/code/notes", "notes", ProjectKind::Folder),
        ];
        let model = model();
        let rows = project_rows(&model, Some(&repos), None, "", &[], 0);
        let shown: Vec<_> = rank(&rows, "")
            .into_iter()
            .map(|ix| &rows[ix])
            .filter(|r| matches!(r.target, Target::OpenRepo(_)))
            .map(|r| (r.title.as_str(), r.glyph.map(|g| g.0), r.tag.as_deref()))
            .collect();
        assert_eq!(
            shown,
            [
                ("notes", Some(Icon::Folder), None),
                ("zeta", Some(Icon::Repo), None),
                ("Home", Some(Icon::Folder), Some("folder · no worktrees")),
            ]
        );
        // `~` finds Home first, with no row for the path besides it; so
        // does its name.
        for typed in ["~", "~/", "home"] {
            let rows = project_rows(&model, Some(&repos), None, typed, &[], 0);
            let shown = rank(&rows, typed);
            assert_eq!(rows[shown[0]].title, "Home", "{typed}");
            assert!(
                !rows
                    .iter()
                    .any(|r| r.tag.as_deref() == Some("use this path")),
                "{typed}"
            );
        }
        // `~name` is a search, not a path to complete.
        assert_eq!(complete_path("~notes"), None);
        assert_eq!(complete_path("~"), Some("~/".into()));
    }

    #[test]
    fn picker_offers_a_typed_directory_and_completes_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_str().unwrap().to_owned();
        for dir in ["checkle", "checklist", "claude-history", ".hidden"] {
            std::fs::create_dir(tmp.path().join(dir)).unwrap();
        }
        std::fs::write(tmp.path().join("check.txt"), "").unwrap();
        let model = model();
        let path = tmp.path().join("checkle").display().to_string();
        let rows = checked_rows(&model, Some(&[]), &[], None, &path);
        let shown: Vec<&Target> = (rank(&rows, &path).into_iter())
            .map(|ix| &rows[ix].target)
            .collect();
        // Opened as it is, or with git set up in it.
        let init = Target::Create {
            path: path.clone(),
            init: true,
        };
        assert_eq!(
            shown[shown.len() - 2..],
            [&Target::OpenRepo(path.clone()), &init]
        );
        let open = rows
            .iter()
            .find(|r| r.target == Target::OpenRepo(path.clone()));
        assert_eq!(open.unwrap().tag.as_deref(), Some("use this path"));
        // A trailing slash names the same directory.
        let rows = checked_rows(&model, Some(&[]), &[], None, &format!("{path}/"));
        assert!(
            rows.iter()
                .any(|r| r.target == Target::OpenRepo(path.clone()))
        );
        // Not a directory: made there. Not a path, with no root to make
        // it in: nothing offered.
        let nope = tmp.path().join("nope").display().to_string();
        let made = checked_rows(&model, Some(&[]), &[], None, &nope);
        assert_eq!(
            made.iter().map(|r| &r.target).collect::<Vec<_>>(),
            [&Target::Create {
                path: nope,
                init: false
            }]
        );
        // With no roots, a name says how one could be made.
        let named = checked_rows(&model, Some(&[]), &[], None, "checkle");
        assert!(
            matches!(&named[..], [Row { target: Target::Unusable(why), .. }] if why.starts_with("add a project root")),
            "{named:?}"
        );

        // The shared part of what starts with it, then the one match.
        assert_eq!(
            complete_path(&format!("{root}/ch")),
            Some(format!("{root}/checkl"))
        );
        // Nothing more is shared: nothing to complete.
        assert_eq!(complete_path(&format!("{root}/checkl")), None);
        assert_eq!(
            complete_path(&format!("{root}/checkle")),
            Some(format!("{root}/checkle/"))
        );
        assert_eq!(
            complete_path(&format!("{root}/cl")),
            Some(format!("{root}/claude-history/"))
        );
        // Hidden directories only when asked for; files never.
        assert_eq!(
            complete_path(&format!("{root}/.h")),
            Some(format!("{root}/.hidden/"))
        );
        assert_eq!(complete_path(&format!("{root}/x")), None);
        assert_eq!(complete_path("checkle"), None);
    }

    #[test]
    fn a_path_completes_to_a_directory_further_along_it() {
        let home = Some(Path::new("/home/dev"));
        let to = |query: &str, dir: &str| complete_to(query, dir, home);
        let done = Some("/home/dev/todoapp/".to_owned());
        assert_eq!(to("/home/dev/", "/home/dev/todoapp"), done);
        assert_eq!(to("/home/dev/to", "/home/dev/todoapp"), done);
        assert_eq!(to("~/to", "/home/dev/todoapp"), Some("~/todoapp/".into()));
        // The directory typed, one beside it and a name lead nowhere.
        assert_eq!(to("/home/dev/", "/home/dev"), None);
        assert_eq!(to("/home/dev/x", "/home/dev/todoapp"), None);
        assert_eq!(to("todo", "/home/dev/todoapp"), None);
    }

    #[gpui::test]
    fn tab_completes_the_folder_highlighted_where_no_name_is_shared(cx: &mut gpui::TestAppContext) {
        setup(cx);
        let (chooser, cx) = open_picker(cx);
        let entry = |name: &str| chasm_protocol::DirectoryEntry {
            name: name.into(),
            path: format!("/home/dev/{name}"),
        };
        chooser.update_in(cx, |c, window, cx| {
            c.picker.as_mut().unwrap().remote = Some(RemoteBrowse {
                server_id: crate::hosts::ServerId::parse("srv-build").ok(),
                host_name: "build".into(),
                home: None,
                home_req: None,
                browsed: Some(RemoteBrowseCache {
                    requested: "/home/dev".into(),
                    result: Ok((
                        "/home/dev".into(),
                        Some("/home".into()),
                        vec![entry("projects"), entry("todoapp")],
                    )),
                }),
                browse_req: None,
                earlier: None,
                validate_req: None,
                validated: None,
            });
            c.query.update(cx, |q, cx| q.replace_all("/home/dev/", cx));
            c.refilter(cx);
            c.selected = (c.shown.iter())
                .position(|&ix| c.rows[ix].title == "todoapp")
                .unwrap();
            c.complete(window, cx);
            assert_eq!(c.query.read(cx).text(), "/home/dev/todoapp/");
        });
    }

    /// `~` typed for a server is its home, whatever the home here is.
    #[gpui::test]
    fn a_tilde_path_makes_a_project_in_the_servers_home(cx: &mut gpui::TestAppContext) {
        use chasm_protocol::{CheckoutValidation, DirectoryEntry};
        setup(cx);
        let (chooser, cx) = open_picker(cx);
        chooser.update_in(cx, |c, window, cx| {
            c.picker.as_mut().unwrap().remote = Some(RemoteBrowse {
                server_id: crate::hosts::ServerId::parse("srv-build").ok(),
                host_name: "build".into(),
                home: Some("/srv/home/dev".into()),
                home_req: None,
                browsed: Some(RemoteBrowseCache {
                    requested: "/srv/home/dev".into(),
                    result: Ok((
                        "/srv/home/dev".into(),
                        Some("/srv/home".into()),
                        vec![DirectoryEntry {
                            name: "todoapp".into(),
                            path: "/srv/home/dev/todoapp".into(),
                        }],
                    )),
                }),
                browse_req: None,
                earlier: None,
                validate_req: None,
                validated: Some(("/srv/home/dev/x".into(), CheckoutValidation::Missing {})),
            });
            let shown = |c: &mut Chooser, query: &str, cx: &mut Context<Chooser>| {
                c.query.update(cx, |q, cx| q.replace_all(query, cx));
                c.refilter(cx);
                (c.shown.iter().map(|&ix| c.rows[ix].target.clone()))
                    .filter(|t| !t.is_action())
                    .collect::<Vec<_>>()
            };
            let create = Target::Create {
                path: "/srv/home/dev/x".into(),
                init: false,
            };
            assert_eq!(shown(c, "~/x", cx), [create]);
            let listed = shown(c, "~/to", cx);
            assert_eq!(listed[0], Target::OpenRepo("/srv/home/dev/todoapp".into()));
            // Completing keeps the path as it was typed.
            c.complete(window, cx);
            assert_eq!(c.query.read(cx).text(), "~/todoapp/");
        });
    }

    /// A hub that never connects, and the picker's bindings.
    fn setup(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            chasm_editor::init(cx);
            init(cx);
            SyncHub::init_offline(cx);
        });
    }

    /// A project picker with no registered projects, so the repositories
    /// are all it can list.
    fn open_picker(
        cx: &mut gpui::TestAppContext,
    ) -> (Entity<Chooser>, &mut gpui::VisualTestContext) {
        open_picker_for(Opens::Shell, cx)
    }

    fn open_picker_for(
        opens: Opens,
        cx: &mut gpui::TestAppContext,
    ) -> (Entity<Chooser>, &mut gpui::VisualTestContext) {
        let model = Rc::new(SidebarModel::build_placed(&[]));
        let (chooser, cx) = cx.add_window_view(|window, cx| {
            let hub = SyncHub::global(cx);
            Chooser::projects(hub, model, None, opens, window, cx)
        });
        cx.run_until_parked();
        (chooser, cx)
    }

    fn repos_asked(cx: &mut gpui::VisualTestContext) -> Vec<FetchId> {
        cx.update(|_, cx| {
            (SyncHub::global(cx).read(cx).asked().iter())
                .filter(|(_, r)| matches!(r, FetchReq::Repos {}))
                .map(|(id, _)| *id)
                .collect()
        })
    }

    fn answer(repos: Vec<Repo>, cx: &mut gpui::VisualTestContext) {
        answer_with_roots(repos, Vec::new(), cx);
    }

    fn answer_with_roots(repos: Vec<Repo>, roots: Vec<RepoRoot>, cx: &mut gpui::VisualTestContext) {
        let req = *repos_asked(cx)
            .last()
            .expect("the repositories were asked for");
        cx.update(|_, cx| {
            SyncHub::global(cx).update(cx, |hub, cx| {
                let suggestions = Suggestions::default();
                let body = FetchBody::Repos {
                    repos,
                    roots,
                    suggestions,
                };
                hub.answer(req, Ok(body), cx)
            })
        });
        cx.run_until_parked();
    }

    fn shows(selector: &'static str, cx: &mut gpui::VisualTestContext) -> bool {
        cx.run_until_parked();
        cx.debug_bounds(selector).is_some()
    }

    #[gpui::test]
    fn the_picker_says_nothing_matches_only_once_it_has_a_list(cx: &mut gpui::TestAppContext) {
        setup(cx);
        let (chooser, cx) = open_picker(cx);
        assert!(shows("chooser-loading", cx));
        assert!(!shows("chooser-empty", cx));
        // A query can't rule anything out before the list is in.
        chooser.update_in(cx, |c, _, cx| {
            c.query.update(cx, |q, cx| q.set_text("zzz", cx))
        });
        assert!(shows("chooser-loading", cx));
        assert!(!shows("chooser-empty", cx));

        answer(vec![repo("/code/alpha", None, None)], cx);
        assert!(!shows("chooser-loading", cx));
        assert!(shows("chooser-empty", cx));
        chooser.update_in(cx, |c, _, cx| {
            c.query.update(cx, |q, cx| q.set_text("", cx))
        });
        assert!(!shows("chooser-empty", cx));
        chooser.read_with(cx, |c, _| assert_eq!(titles(&c.rows, &c.shown), ["alpha"]));
    }

    #[gpui::test]
    fn a_name_offers_to_make_a_project_once_checked(cx: &mut gpui::TestAppContext) {
        setup(cx);
        let tmp = tempfile::tempdir().unwrap();
        let base = chasm_core::os::canonicalize(tmp.path()).unwrap();
        let (code, missing) = (base.join("code"), base.join("missing"));
        std::fs::create_dir(&code).unwrap();
        let roots = [&missing, &code]
            .map(|p| RepoRoot {
                path: p.to_string_lossy().into_owned(),
                profile: None,
                of_profile: None,
                status: RootStatus::Scanned { count: 0 },
            })
            .to_vec();
        let (chooser, cx) = open_picker_for(Opens::Agent, cx);
        answer_with_roots(Vec::new(), roots, cx);
        chooser.update_in(cx, |c, _, cx| {
            c.query.update(cx, |q, cx| q.set_text("acme", cx))
        });
        // Nothing is said until the check is done.
        chooser.read_with(cx, |c, cx| {
            assert!(!c.picker.as_ref().unwrap().checked(c.query.read(cx).text()));
        });
        cx.run_until_parked();
        assert!(!shows("chooser-empty", cx));
        chooser.read_with(cx, |c, _| {
            let offered: Vec<&Target> = (c.shown.iter())
                .map(|ix| &c.rows[*ix].target)
                .filter(|t| !t.is_action())
                .collect();
            let at = crate::paths::tilde(&missing.to_string_lossy());
            assert_eq!(
                offered,
                [
                    &Target::Create {
                        path: code.join("acme").to_string_lossy().into_owned(),
                        init: false,
                    },
                    &Target::Unusable(format!("{at} doesn't exist")),
                ]
            );
        });
    }

    #[gpui::test]
    fn a_reopened_picker_lists_the_last_repositories_and_asks_again(cx: &mut gpui::TestAppContext) {
        setup(cx);
        let (_, vcx) = open_picker(cx);
        answer(vec![repo("/code/alpha", None, None)], vcx);
        let first = repos_asked(vcx).len();

        let (chooser, vcx) = open_picker(cx);
        // At once, before chasmd answers again.
        chooser.read_with(vcx, |c, _| assert_eq!(titles(&c.rows, &c.shown), ["alpha"]));
        assert!(!shows("chooser-loading", vcx));
        assert_eq!(repos_asked(vcx).len(), first + 1, "no refresh asked");

        // The refresh replaces it; a failed one keeps it, quietly.
        answer(
            vec![
                repo("/code/alpha", None, None),
                repo("/code/beta", None, None),
            ],
            vcx,
        );
        chooser.read_with(vcx, |c, _| {
            assert_eq!(titles(&c.rows, &c.shown), ["alpha", "beta"])
        });
        let req = *repos_asked(vcx).last().unwrap();
        vcx.update(|_, cx| {
            SyncHub::global(cx).update(cx, |hub, cx| {
                hub.answer(req, Err(FetchError::NotFound {}), cx)
            })
        });
        chooser.read_with(vcx, |c, _| {
            assert_eq!(titles(&c.rows, &c.shown), ["alpha", "beta"]);
            assert!(c.picker.as_ref().unwrap().error.is_none());
        });
    }

    #[gpui::test]
    fn the_picker_uses_the_requested_action_or_its_alternate(cx: &mut gpui::TestAppContext) {
        setup(cx);
        for (opens, enter, cmd_enter) in [
            (Opens::Project, Opens::Project, Opens::Shell),
            (Opens::Shell, Opens::Shell, Opens::Agent),
            (Opens::Agent, Opens::Agent, Opens::Shell),
        ] {
            let (chooser, vcx) = open_picker_for(opens, cx);
            answer(vec![repo("/code/alpha", None, None)], vcx);
            if opens == Opens::Project {
                vcx.update(|_, cx| {
                    let picker = chooser.read(cx);
                    assert_eq!(picker.rows[picker.shown[0]].target, Target::OpenFolder);
                });
                vcx.simulate_keystrokes("a l p h a");
            }
            let chosen = Rc::new(std::cell::RefCell::new(Vec::new()));
            let seen = chosen.clone();
            vcx.update(|_, cx| {
                cx.subscribe(&chooser, move |_, event: &ChooserEvent, _| {
                    if let ChooserEvent::Chose(target, opens, key) = event {
                        seen.borrow_mut().push((target.clone(), *opens, *key));
                    }
                })
                .detach()
            });
            vcx.simulate_keystrokes("enter");
            vcx.simulate_keystrokes(chasm_editor::secondary!("enter"));
            let alpha = Target::OpenRepo("/code/alpha".into());
            assert_eq!(
                *chosen.borrow(),
                [
                    (alpha.clone(), enter, Some("enter")),
                    (alpha, cmd_enter, Some("enter")),
                ]
            );
        }
    }
}

#[cfg(test)]
mod offer_tests {
    use super::*;

    fn root(path: &Path, profile: Option<&str>) -> RepoRoot {
        RepoRoot {
            path: path.to_string_lossy().into_owned(),
            profile: profile.map(str::to_owned),
            of_profile: None,
            status: RootStatus::Scanned { count: 0 },
        }
    }

    /// The offers `query` makes, as their verb, name and path or reason.
    fn offered(roots: &[RepoRoot], profile: Option<&str>, query: &str) -> Vec<String> {
        let model = SidebarModel::default();
        let rows = checked_rows(&model, Some(&[]), roots, profile, query);
        rank(&rows, query)
            .into_iter()
            .map(|ix| &rows[ix])
            .filter(|r| r.target.makes())
            .map(|r| format!("{} {} | {}", r.verb.unwrap(), r.title, r.path))
            .collect()
    }

    #[test]
    fn a_name_offers_a_new_project_in_each_root_of_the_profile_shown() {
        let tmp = tempfile::tempdir().unwrap();
        let base = chasm_core::os::canonicalize(tmp.path()).unwrap();
        let (code, work, other) = (base.join("code"), base.join("work"), base.join("other"));
        for dir in [&code, &work, &other, &work.join("acme")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::create_dir_all(code.join("api/.git")).unwrap();
        let roots = [
            root(&code, Some("me")),
            root(&base.join("missing"), Some("me")),
            root(&work, Some("me")),
            root(&other, Some("them")),
        ];
        let at = |p: &Path| crate::paths::tilde(&p.to_string_lossy());
        // Setting git up in the folder that is there comes first; a root
        // that isn't there says so; the other profile's root isn't
        // offered.
        let missing = |name: &str| {
            format!(
                "Can't create {} | {} doesn't exist",
                at(&base.join("missing").join(name)),
                at(&base.join("missing"))
            )
        };
        assert_eq!(
            offered(&roots, Some("me"), "acme"),
            [
                format!("Set up git in acme | {}", at(&work.join("acme"))),
                format!("Create acme | {}", at(&code.join("acme"))),
                missing("acme"),
            ]
        );
        // A repository there already is listed, not offered.
        assert_eq!(
            offered(&roots, Some("me"), "api"),
            [
                format!("Create api | {}", at(&work.join("api"))),
                missing("api")
            ]
        );
        assert_eq!(
            offered(&roots, Some("me"), "a b"),
            Vec::<String>::new(),
            "several words are a search"
        );
        assert_eq!(
            offered(&roots, Some("me"), "a:b"),
            ["Can't create a:b | ':' isn't allowed: use letters, digits, '.', '_' and '-'"]
        );
        assert_eq!(offered(&roots, Some("me"), "~acme"), Vec::<String>::new());
        // A typed path: inside a repository, or with no parent.
        let inside = code.join("api").join("sub");
        assert_eq!(
            offered(&roots, None, &inside.to_string_lossy()),
            [format!(
                "Can't create {} | it would be inside the repository {}",
                at(&inside),
                at(&code.join("api"))
            )]
        );
        let orphan = base.join("gone").join("x");
        assert_eq!(
            offered(&roots, None, &orphan.to_string_lossy()),
            [format!(
                "Can't create {} | {} doesn't exist",
                at(&orphan),
                at(&base.join("gone"))
            )]
        );
    }

    #[test]
    fn a_project_s_own_name_opens_it_rather_than_offering_one() {
        let tmp = tempfile::tempdir().unwrap();
        let code = chasm_core::os::canonicalize(tmp.path()).unwrap();
        let repos = [Repo {
            path: code.join("acme").to_string_lossy().into_owned(),
            name: "acme".into(),
            kind: ProjectKind::Git,
            project: None,
            root: None,
            last: None,
            profile: None,
        }];
        let model = SidebarModel::default();
        let rows = checked_rows(&model, Some(&repos), &[root(&code, None)], None, "Acme");
        assert!(rows.iter().all(|r| !r.target.makes()));
    }

    #[test]
    fn custom_project_name_sorts_searches_and_suppresses_container_create_offer() {
        let tmp = tempfile::tempdir().unwrap();
        let code = chasm_core::os::canonicalize(tmp.path()).unwrap();
        // Workmux container folder ~/code/app exists on disk (not a git repo),
        // with primary checkout at ~/code/app/master renamed to "app".
        let container = code.join("app");
        let master = container.join("master");
        std::fs::create_dir_all(&master).unwrap();
        let repos = [
            Repo {
                path: master.to_string_lossy().into_owned(),
                name: "app".into(),
                kind: ProjectKind::Git,
                project: Some(ProjectId("p-app".into())),
                root: Some(code.to_string_lossy().into_owned()),
                last: None,
                profile: None,
            },
            Repo {
                path: code.join("zeta").to_string_lossy().into_owned(),
                name: "zeta".into(),
                kind: ProjectKind::Git,
                project: Some(ProjectId("p-zeta".into())),
                root: Some(code.to_string_lossy().into_owned()),
                last: None,
                profile: None,
            },
        ];
        let model = SidebarModel::default();
        // Sorted by display name: "app" before "zeta".
        let all = checked_rows(&model, Some(&repos), &[root(&code, None)], None, "");
        let titles: Vec<_> = all.iter().map(|r| r.title.as_str()).collect();
        assert_eq!(titles, ["app", "zeta"]);

        // Typing "app" matches the custom display name and suppresses "Set up git in app".
        let by_name = checked_rows(&model, Some(&repos), &[root(&code, None)], None, "app");
        assert!(by_name.iter().any(|r| r.title == "app"));
        assert!(by_name.iter().all(|r| !r.target.makes()));

        // Typing "master" still finds the project via its path detail.
        let by_path = checked_rows(&model, Some(&repos), &[root(&code, None)], None, "master");
        assert!(by_path.iter().any(|r| r.title == "app"));

        // Typing an explicit path still offers to create/open a new project.
        let fresh = code.join("brand-new");
        let by_explicit = checked_rows(
            &model,
            Some(&repos),
            &[root(&code, None)],
            None,
            fresh.to_str().unwrap(),
        );
        assert!(by_explicit.iter().any(|r| r.target.makes()));
    }

    #[test]
    fn main_picker_shows_open_project_on_remote_under_more_never_add_server() {
        let srv = crate::hosts::ServerId::parse("srv-build").unwrap();
        let (top_actions, more_actions) =
            action_rows_split(false, false, &[(srv.clone(), "build".into())]);
        assert!(
            top_actions
                .iter()
                .chain(&more_actions)
                .all(|r| !r.title.to_lowercase().contains("add server")),
            "project picker must never show Add server…"
        );
        assert!(top_actions.iter().all(|r| r.project.is_empty()));
        let remote_row = more_actions
            .iter()
            .find(|r| r.target == Target::OpenRemoteProject(srv.clone()))
            .expect("expected Open project on build…");
        assert_eq!(remote_row.project, "More");
        assert_eq!(remote_row.title, "Open project on build…");

        let remote_actions = action_rows_for(true, true, &[(srv, "build".into())]);
        assert!(remote_actions.is_empty());
    }

    #[test]
    fn remote_picker_uses_server_browse_and_validation_never_local_fs() {
        use chasm_protocol::{CheckoutValidation, DirectoryEntry};
        let tmp = tempfile::tempdir().unwrap();
        let same_path = tmp.path().to_str().unwrap().to_owned();
        let missing_rows = remote_path_rows(
            "build",
            &same_path,
            Some(&(same_path.clone(), CheckoutValidation::Missing {})),
            None,
        );
        assert_eq!(missing_rows.len(), 1);
        assert!(matches!(missing_rows[0].target, Target::Unusable(_)));

        let valid_rows = remote_path_rows(
            "build",
            &same_path,
            Some(&(
                same_path.clone(),
                CheckoutValidation::Valid {
                    path: same_path.clone(),
                    kind: ProjectKind::Git,
                    project: None,
                    profile: None,
                    main: Some(same_path.clone()),
                    branch: Some("main".into()),
                    head: None,
                },
            )),
            Some(&(
                "/srv".into(),
                None,
                vec![DirectoryEntry {
                    name: "app".into(),
                    path: "/srv/app".into(),
                }],
            )),
        );
        assert!(
            valid_rows
                .iter()
                .any(|r| r.target == Target::OpenRepo(same_path.clone()))
        );
        // Validated remote path uses basename as title and deduplicates the
        // matching browsed folder entry.
        let dedup_rows = remote_path_rows(
            "chasm-remote-test",
            "/home/dev/projects/demo-repo",
            Some(&(
                "/home/dev/projects/demo-repo".into(),
                CheckoutValidation::Valid {
                    path: "/home/dev/projects/demo-repo".into(),
                    kind: ProjectKind::Git,
                    project: None,
                    profile: None,
                    main: Some("/home/dev/projects/demo-repo".into()),
                    branch: Some("main".into()),
                    head: None,
                },
            )),
            Some(&(
                "/home/dev/projects".into(),
                Some("/home/dev".into()),
                vec![
                    DirectoryEntry {
                        name: "demo-repo".into(),
                        path: "/home/dev/projects/demo-repo".into(),
                    },
                    DirectoryEntry {
                        name: "other-repo".into(),
                        path: "/home/dev/projects/other-repo".into(),
                    },
                ],
            )),
        );
        let matches: Vec<_> = dedup_rows
            .iter()
            .filter(|r| r.path == "/home/dev/projects/demo-repo")
            .collect();
        assert_eq!(
            matches.len(),
            1,
            "expected deduplicated row: {dedup_rows:?}"
        );
        assert_eq!(matches[0].title, "demo-repo");
        assert_eq!(matches[0].detail, "/home/dev/projects/demo-repo");
        assert_eq!(
            remote_complete_from_entries(
                "/srv/a",
                Some(&(
                    "/srv".into(),
                    None,
                    vec![DirectoryEntry {
                        name: "app".into(),
                        path: "/srv/app".into(),
                    }],
                )),
            )
            .as_deref(),
            Some("/srv/app/")
        );
        let model = SidebarModel::default();
        let rows = project_rows_for_host(&model, None, None, &same_path, &[], 0, true);
        assert!(
            rows.iter()
                .all(|r| r.target != Target::OpenRepo(same_path.clone())),
            "remote project_rows_for_host must never call local typed_dir"
        );
        // Stale browse entries from `/home/dev` must never show for `/other/`.
        let stale_rows = remote_path_rows(
            "build",
            "/other/",
            None,
            Some(&(
                "/home/dev".into(),
                None,
                vec![DirectoryEntry {
                    name: "secret".into(),
                    path: "/home/dev/secret".into(),
                }],
            )),
        );
        assert!(stale_rows.is_empty());
    }

    #[test]
    fn remote_picker_offers_to_create_a_missing_project() {
        use chasm_protocol::{CheckoutValidation, DirectoryEntry};
        let listing = (
            "/home/dev".to_owned(),
            Some("/home".to_owned()),
            vec![DirectoryEntry {
                name: "projects".into(),
                path: "/home/dev/projects".into(),
            }],
        );
        let rows = |path: &str, listing| {
            let missing = (path.to_owned(), CheckoutValidation::Missing {});
            remote_path_rows("build", path, Some(&missing), listing)
        };
        let create = |path: &str| Target::Create {
            path: path.to_owned(),
            init: false,
        };

        let fresh = rows("/home/dev/todoapp", Some(&listing));
        assert_eq!(fresh.len(), 1, "{fresh:?}");
        assert_eq!(fresh[0].target, create("/home/dev/todoapp"));
        assert_eq!(fresh[0].title, "todoapp");

        // A folder the name starts comes first, for Enter to open.
        let partial = rows("/home/dev/pro", Some(&listing));
        let targets: Vec<_> = partial.iter().map(|r| r.target.clone()).collect();
        assert_eq!(
            targets,
            [
                Target::OpenRepo("/home/dev/projects".into()),
                create("/home/dev/pro"),
            ]
        );

        // Nothing is offered under a folder the server hasn't listed, nor
        // for a name no project can have.
        for (path, listing) in [
            ("/nowhere/app", None),
            ("/nowhere/app", Some(&listing)),
            ("/home/dev/my app", Some(&listing)),
        ] {
            let rows = rows(path, listing);
            assert_eq!(rows.len(), 1, "{path}: {rows:?}");
            assert!(matches!(rows[0].target, Target::Unusable(_)), "{path}");
        }
    }

    #[test]
    fn remote_rows_hold_still_until_the_server_answers() {
        use chasm_protocol::{CheckoutValidation, DirectoryEntry};
        let missing = |path: &str| (path.to_owned(), CheckoutValidation::Missing {});
        let listing = (
            "/home/dev".to_owned(),
            Some("/home".to_owned()),
            vec![DirectoryEntry {
                name: "projects".into(),
                path: "/home/dev/projects".into(),
            }],
        );
        type Listing = (String, Option<String>, Vec<DirectoryEntry>);
        fn shows(
            query: &str,
            validated: &(String, CheckoutValidation),
            listing: Option<&Listing>,
        ) -> Vec<(Target, String, String)> {
            let expected = remote_expected(query, Some(validated), listing);
            remote_path_rows("build", query, expected.as_ref(), listing)
                .into_iter()
                .map(|r| (r.target, r.title, r.path))
                .collect()
        }
        // Each key shows at once what the server's answer then does.
        for (before, query, listing) in [
            ("/home/dev/tod", "/home/dev/todo", Some(&listing)),
            ("/home/dev/p", "/home/dev/pr", Some(&listing)),
            ("/home/dev/my", "/home/dev/my app", Some(&listing)),
            ("/nowhere/a", "/nowhere/ap", None),
            ("/nowhere/app", "/nowhere/app/", None),
            ("/nowhere/app/", "/nowhere/app/x", None),
        ] {
            let waiting = shows(query, &missing(before), listing);
            let answered = shows(query, &missing(query), listing);
            assert!(!waiting.is_empty(), "{query}");
            assert_eq!(waiting, answered, "{query}");
        }
        // What the listing has, or can't tell of, waits for the answer, and
        // an answer that came is taken over the listing.
        let elsewhere = missing("/home/dev/a");
        let expected = |query, validated| remote_expected(query, validated, Some(&listing));
        assert_eq!(expected("/home/dev/projects", None), None);
        assert_eq!(expected("/home/dev/.config", None), None);
        assert_eq!(expected("/srv/app", Some(&elsewhere)), None);
        let file = (
            "/home/dev/notes".to_owned(),
            CheckoutValidation::NotDirectory {},
        );
        assert_eq!(expected("/home/dev/notes", Some(&file)), Some(file.clone()));
    }

    #[test]
    fn going_into_a_remote_folder_keeps_its_row() {
        use chasm_protocol::{CheckoutValidation, DirectoryEntry};
        let listed = |dir: &str, names: &[&str]| {
            let entries = (names.iter())
                .map(|name| DirectoryEntry {
                    name: (*name).into(),
                    path: format!("{dir}/{name}"),
                })
                .collect();
            Some(RemoteBrowseCache {
                requested: dir.into(),
                result: Ok((dir.into(), None, entries)),
            })
        };
        let targets = |remote: &RemoteBrowse, query: &str| -> Vec<Target> {
            (remote.rows(query).into_iter().map(|r| r.target)).collect()
        };
        let open = |path: &str| Target::OpenRepo(path.into());
        let app = "/home/dev/todoapp";
        // ⇥ took `/home/dev/todo`, which is missing, into its one match.
        let mut remote = RemoteBrowse {
            server_id: None,
            host_name: "build".into(),
            home: None,
            home_req: None,
            browse_req: None,
            browsed: listed("/home/dev", &["projects", "todoapp"]),
            earlier: None,
            validate_req: None,
            validated: Some(("/home/dev/todo".into(), CheckoutValidation::Missing {})),
        };
        assert_eq!(targets(&remote, "/home/dev/todoapp/"), [open(app)]);
        // Its own listing may come before the server says what it is.
        remote.earlier = remote.browsed.take();
        remote.browsed = listed(app, &["src"]);
        let both = [open(app), open("/home/dev/todoapp/src")];
        assert_eq!(targets(&remote, "/home/dev/todoapp/"), both);
        // Nothing is made up for a folder that wasn't listed.
        assert_eq!(targets(&remote, "/home/dev/other/"), []);
    }

    #[test]
    fn remote_copy_action_is_separate_and_never_add_server() {
        let srv = crate::hosts::ServerId::parse("srv-build").unwrap();
        let row = remote_copy_action(srv.clone(), "build");
        assert_eq!(row.project, "More");
        assert_eq!(
            row.title,
            format!("Copy from {}…", crate::hosts::local_name_in_text())
        );
        assert_eq!(row.target, Target::CopyFromLocal(srv));
        assert!(row.target.is_action());
        assert!(!row.title.to_lowercase().contains("add server"));
    }
}
