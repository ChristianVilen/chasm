//! Opens what waits in the app's queue (`crate::open_links`), one request
//! at a time, once the window knows its projects and layout: a session
//! link shows its session, a folder link or a folder dropped on the Dock
//! icon its checkout. The next request waits for the last one's
//! confirmation, profile switch and navigation. Nothing here starts an
//! agent, runs a prompt, opens a shell or restores an archived session.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chasm_model::link::{Link, LinkError};
use chasm_model::{SessionId, SessionMention};
use chasm_protocol::{ActResult, Action, Created, ProjectId, ProjectKind, WorktreeRef};
use gpui::{AppContext as _, Context, Task, Window};

use super::{PendingSheet, Shell, describe, profiles};
use crate::open_links::{Queue, Request, Target, take_turned_away};

/// How long navigation that needs no answer from the user may take before
/// the next request goes ahead regardless, and the request is reported.
const PATIENCE: Duration = Duration::from_secs(15);

/// The request being opened, and the batch it came in.
#[derive(Default)]
pub(super) struct Opener {
    opening: Option<Opening>,
    batch: Option<Batch>,
    /// Wakes the window once [`PATIENCE`] runs out.
    timer: Option<Task<()>>,
    /// Set once the timer fired.
    late: bool,
    /// The last [`Opening::id`].
    last_id: u64,
}

struct Opening {
    /// Tells this request's answers from an earlier one's.
    id: u64,
    request: Request,
    stage: Stage,
    /// Whether it asked chasmd to list its checkout's project.
    listed: bool,
    /// Whether the user was asked something when it last went on.
    asking: bool,
    /// Whether the user chose a profile for its checkout's project.
    placed: bool,
}

/// What a request waits on.
enum Stage {
    /// Its folder, checked away from the window's thread.
    Checking,
    /// The user's answer to the sheet asking to open the folder.
    Confirming(Checked),
    /// chasmd's answer to registering the folder's project.
    Registering,
    /// The registered project in the index, with the checkout or folder
    /// that holds the folder.
    Indexing {
        project: ProjectId,
        checked: Checked,
    },
    /// What it shows, showing.
    Showing(Goal),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Goal {
    Session(SessionId),
    Archive(SessionId),
    Worktree(WorktreeRef),
}

/// The requests that came together: they are reported together.
struct Batch {
    id: u64,
    total: usize,
    failures: Vec<String>,
    /// The checkouts or folders opened or on their way, which another of
    /// the batch's requests doesn't open again.
    seen: HashSet<PathBuf>,
}

/// A folder as a request resolves it, before anything registers it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Checked {
    /// As the request gave it.
    requested: PathBuf,
    /// Resolved: absolute, without symlinks.
    pub path: PathBuf,
    /// The nearest directory above or at `path` with a `.git`, if any: the
    /// checkout holding it.
    checkout: Option<PathBuf>,
    /// The repository's main checkout, `checkout` unless that is a linked
    /// worktree.
    pub root: Option<PathBuf>,
    /// The known checkout or folder project that opens for `path`.
    known: Option<WorktreeRef>,
}

impl Checked {
    /// The checkout or folder the request opens, which a batch opens once.
    fn key(&self) -> PathBuf {
        match &self.known {
            Some(w) => PathBuf::from(&w.path),
            None => self.checkout.clone().unwrap_or_else(|| self.path.clone()),
        }
    }

    /// Whether it resolves to the same folder and repository as `other`.
    fn same_place(&self, other: &Checked) -> bool {
        self.path == other.path && self.checkout == other.checkout && self.root == other.root
    }

    /// Of `worktrees`, the one opening the folder: its checkout, else the
    /// folder itself.
    fn holder<'a>(&self, mut worktrees: impl Iterator<Item = &'a str> + Clone) -> Option<String> {
        let wanted = |dir: &Path| {
            let mut worktrees = worktrees.clone();
            worktrees.find(|w| Path::new(w) == dir)
        };
        (self.checkout.as_deref())
            .and_then(wanted)
            .or_else(|| worktrees.find(|w| Path::new(w) == self.path))
            .map(str::to_owned)
    }
}

impl Shell {
    /// Goes on with the queue: finishes the request being opened once it
    /// shows, then starts the next. Waits for the index and the layout.
    pub(super) fn open_queued(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.host.id().is_local() {
            return;
        }
        let turned_away = take_turned_away();
        if turned_away > 0 {
            self.hint(
                format!("{turned_away} links or folders weren't opened: too many were waiting."),
                cx,
            );
            cx.defer_in(window, |_, _, cx| cx.notify());
        }
        if !self.loaded || !self.workspace_loaded {
            return;
        }
        let mut progressed = false;
        loop {
            if self.opener.opening.is_some() {
                progressed |= self.advance_opening(cx);
                if self.opener.opening.is_some() {
                    break;
                }
                progressed = true;
            }
            // A sheet a menu asked for opens first.
            if self.pending_sheet.is_some() {
                break;
            }
            let Some(request) = Queue::global(cx).update(cx, |queue, _| queue.take()) else {
                break;
            };
            self.start_opening(request, cx);
            progressed = true;
        }
        // What a frame changed shows, and is waited on, in the next one: a
        // notification while the window draws asks for none.
        if progressed {
            cx.defer_in(window, |_, _, cx| cx.notify());
        }
    }

    fn start_opening(&mut self, request: Request, cx: &mut Context<Self>) {
        if self
            .opener
            .batch
            .as_ref()
            .is_none_or(|b| b.id != request.batch)
        {
            self.opener.batch = Some(Batch {
                id: request.batch,
                total: 0,
                failures: Vec::new(),
                seen: HashSet::new(),
            });
        }
        if let Some(batch) = &mut self.opener.batch {
            batch.total += 1;
        }
        let target = request.target.clone();
        self.opener.last_id += 1;
        self.opener.opening = Some(Opening {
            id: self.opener.last_id,
            request,
            stage: Stage::Checking,
            listed: false,
            asking: false,
            placed: false,
        });
        self.wait_patiently(cx);
        match target {
            Target::Link(text) => match Link::parse(crate::links::scheme(), &text) {
                Ok(Link::Session(mention)) => self.open_session(mention, cx),
                Ok(Link::Open(path)) => self.check_folder(path, true, None, cx),
                Err(e) => self.finish_opening(Some(link_error(&e)), cx),
            },
            Target::Folder(path) => self.check_folder(path, false, None, cx),
        }
    }

    fn open_session(&mut self, mention: SessionMention, cx: &mut Context<Self>) {
        let archived = self
            .all
            .agent(mention.session)
            .is_some_and(|a| a.archived());
        match self.show_session_link(mention, cx) {
            Ok(()) => {
                self.uncover_panes(cx);
                let goal = match archived {
                    true => Goal::Archive(mention.session),
                    false => Goal::Session(mention.session),
                };
                self.set_stage(Stage::Showing(goal));
            }
            Err(why) => self.finish_opening(Some(why), cx),
        }
    }

    /// Resolves `path` off the window's thread, then goes on with it:
    /// asking first if `ask` and the folder is new to Chasm. `asked` is
    /// what the user agreed to open, checked again before it opens.
    fn check_folder(
        &mut self,
        path: PathBuf,
        ask: bool,
        asked: Option<Checked>,
        cx: &mut Context<Self>,
    ) {
        self.set_stage(Stage::Checking);
        let id = self.opening_id();
        let here: HashSet<_> = self.model.projects.iter().map(|p| p.id.clone()).collect();
        let known = known_checkouts(&self.all, &here);
        let check = cx.background_spawn(async move { check_folder(&path, &known) });
        cx.spawn(async move |this, cx| {
            let checked = check.await;
            this.update(cx, |this, cx| {
                if this.still_at(id, |s| matches!(s, Stage::Checking)) {
                    this.folder_checked(checked, ask, asked, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The id of the request being opened, else 0.
    fn opening_id(&self) -> u64 {
        self.opener.opening.as_ref().map_or(0, |o| o.id)
    }

    /// Whether the request being opened is still request `id`, at a stage
    /// `at` accepts.
    fn still_at(&self, id: u64, at: impl FnOnce(&Stage) -> bool) -> bool {
        (self.opener.opening.as_ref()).is_some_and(|o| o.id == id && at(&o.stage))
    }

    fn folder_checked(
        &mut self,
        checked: Result<Checked, String>,
        ask: bool,
        asked: Option<Checked>,
        cx: &mut Context<Self>,
    ) {
        let checked = match checked {
            Ok(checked) => checked,
            Err(why) => return self.finish_opening(Some(why), cx),
        };
        // A folder agreed to is the batch's already.
        if asked.is_none()
            && let Some(batch) = &mut self.opener.batch
            && !batch.seen.insert(checked.key())
        {
            return self.finish_opening(None, cx);
        }
        // What the user agreed to open is what opens, or they are asked
        // again.
        let changed = asked.as_ref().is_some_and(|a| !a.same_place(&checked));
        if let Some(worktree) = checked.known.clone()
            && !changed
        {
            return self.show_checkout(worktree, cx);
        }
        let agreed = asked.as_ref().is_some_and(|a| *a == checked);
        if ask && !agreed {
            self.pending_sheet = Some(PendingSheet::OpenFolder {
                checked: Box::new(checked.clone()),
                changed,
            });
            self.set_stage(Stage::Confirming(checked));
            return cx.notify();
        }
        self.register_folder(checked, cx);
    }

    /// The user answered the sheet asking to open a folder.
    pub(super) fn folder_answered(&mut self, open: bool, cx: &mut Context<Self>) {
        let Some(Opening {
            stage: Stage::Confirming(checked),
            ..
        }) = &self.opener.opening
        else {
            return;
        };
        let checked = checked.clone();
        if !open {
            return self.finish_opening(None, cx);
        }
        self.wait_patiently(cx);
        self.check_folder(checked.requested.clone(), true, Some(checked), cx);
    }

    fn register_folder(&mut self, checked: Checked, cx: &mut Context<Self>) {
        let Some(text) = checked.path.to_str().map(str::to_owned) else {
            return self
                .finish_opening(Some(format!("Can't open {}.", checked.path.display())), cx);
        };
        if !self.hub.read(cx).state().can_act() {
            return self.finish_opening(
                Some("chasmd isn't connected; the folder can't open now.".to_owned()),
                cx,
            );
        }
        self.set_stage(Stage::Registering);
        let id = self.opening_id();
        let action = Action::OpenProject { path: text.clone() };
        self.act_then(action, cx, move |this, _, result, cx| {
            if !this.still_at(id, |s| matches!(s, Stage::Registering)) {
                return;
            }
            match result {
                ActResult::Done {
                    created: Some(Created::Project { project, .. }),
                    ..
                } => {
                    this.set_stage(Stage::Indexing { project, checked });
                    cx.notify();
                }
                ActResult::Done { .. } => this.finish_opening(
                    Some(format!("Couldn't open {}.", crate::paths::tilde(&text))),
                    cx,
                ),
                ActResult::Rejected { reason } => this.finish_opening(
                    Some(format!(
                        "Couldn't open {}: {}",
                        crate::paths::tilde(&text),
                        describe(&reason)
                    )),
                    cx,
                ),
            }
        });
    }

    /// Selects `worktree` in its profile, as it was left or empty, asking
    /// for the profile of a project that has none.
    fn show_checkout(&mut self, worktree: WorktreeRef, cx: &mut Context<Self>) {
        self.set_stage(Stage::Showing(Goal::Worktree(worktree.clone())));
        self.uncover_panes(cx);
        let unplaced = self.all.multi() && self.all.worktree_profile(&worktree).is_none();
        if unplaced {
            let root = (self.all.projects.iter())
                .find(|p| p.id == worktree.project)
                .map_or_else(|| worktree.path.clone(), |p| p.root.clone());
            self.unplaced = Some(profiles::Unplaced::new(
                root,
                profiles::Retry::Select(worktree),
            ));
            return cx.notify();
        }
        if !self.worktree_elsewhere(&worktree, None, cx) {
            self.select_worktree_showing(worktree, None, cx);
        }
        cx.notify();
    }

    /// Finishes the request being opened once what it shows shows, or
    /// once it is clear it won't; whether it went on to another step.
    fn advance_opening(&mut self, cx: &mut Context<Self>) -> bool {
        let asking = self.sheet.is_some()
            || self.pending_sheet.is_some()
            || self.switcher.is_some()
            || self.unplaced.is_some()
            || self.assigning.is_some();
        let Some(opening) = &mut self.opener.opening else {
            return false;
        };
        opening.placed |= self.assigning.is_some();
        let answered = opening.asking && !asking;
        opening.asking = asking;
        // The user's answer took none of the patience.
        if answered {
            self.wait_patiently(cx);
        }
        let Some(opening) = &self.opener.opening else {
            return false;
        };
        let settled = !self.switch_pending() && self.pending_jump.is_none();
        let indexed = match &opening.stage {
            Stage::Indexing { project, checked } => (self.all.projects.iter())
                .find(|p| p.id == *project)
                .and_then(|p| checked.holder(p.worktrees.iter().map(|w| w.path.as_str())))
                .map(|w| WorktreeRef {
                    project: project.clone(),
                    path: w,
                }),
            _ => None,
        };
        // The sidebar shows only what it lists, and a path link reopens a
        // project the user removed from it. Its profile's list, once the
        // window shows that profile.
        if let Stage::Showing(Goal::Worktree(worktree)) = &opening.stage
            && !opening.listed
            && !self.switch_pending()
            && self.all.worktree_profile(worktree).is_some()
            && !self.listed_in_sidebar(worktree, cx)
        {
            let project = worktree.project.clone();
            self.hub
                .update(cx, |hub, _| hub.act(Action::ListSidebarProject { project }));
            if let Some(opening) = &mut self.opener.opening {
                opening.listed = true;
            }
            return true;
        }
        let failed = match &opening.stage {
            // The sheet went without an answer.
            Stage::Confirming(_) if self.sheet.is_none() && self.pending_sheet.is_none() => {
                Some(None)
            }
            Stage::Showing(goal) if settled && !asking => match goal {
                Goal::Session(id) => {
                    let shown = self.chat_in_view() == Some(*id)
                        && self.pending_turn.is_none()
                        && !self.turn_pending(self.selected_chat().cloned(), cx);
                    shown.then_some(None)
                }
                Goal::Archive(id) if self.all.agent(*id).is_none() => {
                    Some(Some("That session wasn't found.".to_owned()))
                }
                Goal::Archive(id) => {
                    let shown = self.archive_wanted.is_none()
                        && (self.archive.as_ref()).is_some_and(|a| {
                            a.session == *id && !self.turn_pending(Some(a.chat.clone()), cx)
                        });
                    shown.then_some(None)
                }
                Goal::Worktree(worktree) => {
                    let shown = self.loose.is_none()
                        && !self.page_open()
                        && self.worktree.as_ref() == Some(worktree)
                        && self.listed_in_sidebar(worktree, cx);
                    // The user didn't choose a profile for it.
                    let unplaced = !opening.placed
                        && self.all.multi()
                        && self.all.worktree_profile(worktree).is_none();
                    (shown || unplaced).then_some(None)
                }
            },
            _ => None,
        };
        if let Some(worktree) = indexed {
            self.show_checkout(worktree, cx);
            return true;
        }
        if let Some(failure) = failed {
            self.finish_opening(failure, cx);
            return true;
        }
        if (self.opener.opening.as_ref()).is_some_and(|o| matches!(o.stage, Stage::Confirming(_))) {
            return false;
        }
        if self.opener.late && !asking {
            let what = match &opening.request.target {
                Target::Link(_) => "The link",
                Target::Folder(_) => "The folder",
            };
            self.finish_opening(Some(format!("{what} took too long to open.")), cx);
            return true;
        }
        false
    }

    fn turn_pending(
        &self,
        chat: Option<gpui::Entity<crate::chat::ChatView>>,
        cx: &Context<Self>,
    ) -> bool {
        chat.is_some_and(|c| c.read(cx).turn_pending())
    }

    fn set_stage(&mut self, stage: Stage) {
        if let Some(opening) = &mut self.opener.opening {
            opening.stage = stage;
        }
    }

    /// Starts [`PATIENCE`] over for the request being opened.
    fn wait_patiently(&mut self, cx: &mut Context<Self>) {
        self.opener.late = false;
        let id = self.opening_id();
        self.opener.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PATIENCE).await;
            this.update(cx, |this, cx| {
                if this.still_at(id, |_| true) {
                    this.opener.late = true;
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// Ends the request being opened, which failed if `failure` says why,
    /// and says what failed of its batch once the batch is done.
    fn finish_opening(&mut self, failure: Option<String>, cx: &mut Context<Self>) {
        let Some(opening) = self.opener.opening.take() else {
            return;
        };
        self.opener.timer = None;
        self.opener.late = false;
        let Some(batch) = &mut self.opener.batch else {
            return;
        };
        batch.failures.extend(failure);
        if opening.request.last {
            let batch = self.opener.batch.take();
            if let Some(text) = batch.and_then(|b| summary(b.total, &b.failures)) {
                self.hint(text, cx);
            }
        }
        cx.notify();
    }
}

/// What a batch that had `failures` of its `total` requests says.
fn summary(total: usize, failures: &[String]) -> Option<String> {
    match failures {
        [] => None,
        [one] if total == 1 => Some(one.clone()),
        [first, rest @ ..] => Some(format!(
            "{} of {total} couldn't be opened. {first}{}",
            failures.len(),
            match rest.len() {
                0 => String::new(),
                n => format!(" (and {n} more)"),
            }
        )),
    }
}

fn link_error(e: &LinkError) -> String {
    match e {
        LinkError::OtherScheme(scheme) => {
            format!("That {scheme}: link is for another Chasm installation.")
        }
        LinkError::TooLong => "That link is too long to be a Chasm link.".to_owned(),
        LinkError::Malformed(why) | LinkError::Unrepresentable(why) => {
            format!("That isn't a Chasm link this app can open: {why}.")
        }
    }
}

/// A checkout or folder project the index lists, in any profile.
#[derive(Clone)]
struct Known {
    worktree: WorktreeRef,
    kind: ProjectKind,
    /// Whether its project is the window's profile's.
    here: bool,
}

/// The checkouts and folder projects the index lists, every profile's.
fn known_checkouts(all: &crate::sidebar::SidebarModel, here: &HashSet<ProjectId>) -> Vec<Known> {
    (all.projects.iter())
        .flat_map(|p| {
            let known = |path: &str| Known {
                worktree: WorktreeRef {
                    project: p.id.clone(),
                    path: path.to_owned(),
                },
                kind: p.kind,
                here: here.contains(&p.id),
            };
            (p.worktrees.iter())
                .map(|w| known(&w.path))
                .chain([known(&p.root)])
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Resolves the folder a request asks to open, and what Chasm knows of
/// it, reading the file system alone: nothing registers or runs.
fn check_folder(path: &Path, known: &[Known]) -> Result<Checked, String> {
    let shown = crate::paths::tilde(&path.to_string_lossy()).to_string();
    if !path.is_absolute() {
        return Err(format!("{shown} isn't an absolute path."));
    }
    let resolved = match chasm_core::os::canonicalize(path) {
        Ok(p) => p,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(format!("{shown} doesn't exist."));
        }
        Err(e) => return Err(format!("Can't open {shown}: {e}.")),
    };
    if !resolved.is_dir() {
        return Err(format!("{shown} isn't a folder."));
    }
    let checkout = resolved
        .ancestors()
        .find(|dir| dir.join(".git").exists())
        .map(Path::to_path_buf);
    let root = checkout.as_deref().map(main_checkout);
    // A repository's checkout holds the folders under it but those of a
    // repository nested in it; a folder project only its own folder.
    let known = known
        .iter()
        .filter_map(|k| {
            let dir = chasm_core::os::canonicalize(&k.worktree.path).ok()?;
            let holds = match k.kind {
                ProjectKind::Git => checkout.as_ref() == Some(&dir),
                ProjectKind::Folder | ProjectKind::Home => resolved == dir,
            };
            holds.then(|| ((dir.components().count(), k.here), &k.worktree))
        })
        .max_by_key(|(rank, _)| *rank)
        .map(|(_, w)| w.clone());
    Ok(Checked {
        requested: path.to_owned(),
        path: resolved,
        checkout,
        root,
        known,
    })
}

/// The main checkout of the repository whose checkout `checkout` is:
/// itself, unless it is a linked worktree, whose `.git` file names its
/// git directory inside the main checkout's.
fn main_checkout(checkout: &Path) -> PathBuf {
    let linked = || -> Option<PathBuf> {
        let file = std::fs::read_to_string(checkout.join(".git")).ok()?;
        let gitdir = checkout.join(file.strip_prefix("gitdir:")?.trim());
        let common = std::fs::read_to_string(gitdir.join("commondir")).ok()?;
        let common = chasm_core::os::canonicalize(gitdir.join(common.trim())).ok()?;
        (common.file_name()? == ".git").then(|| common.parent().map(Path::to_path_buf))?
    };
    linked().unwrap_or_else(|| checkout.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_batch_says_what_failed_of_it_together() {
        assert_eq!(summary(3, &[]), None);
        assert_eq!(summary(1, &["Gone.".into()]).as_deref(), Some("Gone."));
        assert_eq!(
            summary(3, &["Gone.".into()]).as_deref(),
            Some("1 of 3 couldn't be opened. Gone.")
        );
        assert_eq!(
            summary(3, &["Gone.".into(), "Missing.".into()]).as_deref(),
            Some("2 of 3 couldn't be opened. Gone. (and 1 more)")
        );
    }

    fn known(project: &str, path: &Path, kind: ProjectKind, here: bool) -> Known {
        Known {
            worktree: WorktreeRef {
                project: ProjectId(project.into()),
                path: path.to_string_lossy().into_owned(),
            },
            kind,
            here,
        }
    }

    #[test]
    fn checking_a_folder_resolves_it_and_finds_what_holds_it() {
        let tmp = tempfile::tempdir().unwrap();
        let base = chasm_core::os::canonicalize(tmp.path()).unwrap();
        let repo = base.join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("src/deep")).unwrap();
        std::fs::create_dir_all(base.join("plain")).unwrap();
        std::fs::write(base.join("file"), "").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(repo.join("src"), base.join("link")).unwrap();
        let project = known("p", &repo, ProjectKind::Git, true);
        let known = [project.clone()];
        let project = project.worktree;

        let deep = check_folder(&repo.join("src/deep"), &known).unwrap();
        assert_eq!(deep.path, repo.join("src/deep"));
        assert_eq!(deep.root.as_deref(), Some(repo.as_path()));
        assert_eq!(deep.known.as_ref(), Some(&project));
        assert_eq!(deep.key(), repo);
        #[cfg(unix)]
        {
            let linked = check_folder(&base.join("link"), &known).unwrap();
            assert_eq!(linked.path, repo.join("src"));
            assert_eq!(linked.requested, base.join("link"));
            assert_eq!(linked.known, Some(project));
        }
        let plain = check_folder(&base.join("plain"), &known).unwrap();
        assert_eq!(plain.key(), base.join("plain"));
        assert_eq!((plain.root, plain.known), (None, None));

        let missing = check_folder(&base.join("missing"), &known).unwrap_err();
        assert!(missing.ends_with("doesn't exist."), "{missing}");
        let file = check_folder(&base.join("file"), &known).unwrap_err();
        assert!(file.ends_with("isn't a folder."), "{file}");
        let relative = check_folder(Path::new("relative"), &known).unwrap_err();
        assert!(relative.ends_with("isn't an absolute path."), "{relative}");
    }

    #[test]
    fn a_folder_project_holds_only_its_folder_and_a_repository_not_one_inside_it() {
        let tmp = tempfile::tempdir().unwrap();
        let home = chasm_core::os::canonicalize(tmp.path()).unwrap();
        let repo = home.join("repo");
        let nested = repo.join("vendor/lib");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(nested.join(".git")).unwrap();
        std::fs::create_dir_all(home.join("notes/sub")).unwrap();
        let known = [
            known("h", &home, ProjectKind::Home, true),
            known("n", &home.join("notes"), ProjectKind::Folder, true),
            known("r", &repo, ProjectKind::Git, true),
        ];
        let at = |p: PathBuf| {
            let checked = check_folder(&p, &known).unwrap();
            checked.known.map(|w| w.project.0)
        };
        assert_eq!(at(home.clone()).as_deref(), Some("h"));
        assert_eq!(at(home.join("notes")).as_deref(), Some("n"));
        // Under a folder project, a folder is new.
        assert_eq!(at(home.join("notes/sub")), None);
        assert_eq!(at(repo.join("vendor")).as_deref(), Some("r"));
        // A repository nested in a checkout is its own.
        assert_eq!(at(nested.clone()), None);
        assert_eq!(check_folder(&nested, &known).unwrap().key(), nested);
    }

    #[test]
    fn a_checkout_known_twice_opens_in_the_window_s_profile() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = chasm_core::os::canonicalize(tmp.path()).unwrap();
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        for (first, second) in [(false, true), (true, false)] {
            let known = [
                known("a", &repo, ProjectKind::Git, first),
                known("b", &repo, ProjectKind::Git, second),
            ];
            let checked = check_folder(&repo, &known).unwrap();
            let want = if first { "a" } else { "b" };
            assert_eq!(checked.known.unwrap().project.0, want);
        }
    }

    #[test]
    fn a_linked_worktree_names_its_main_checkout_and_opens_itself() {
        let tmp = tempfile::tempdir().unwrap();
        let base = chasm_core::os::canonicalize(tmp.path()).unwrap();
        let main = base.join("main");
        let linked = main.join(".worktrees/feature");
        let gitdir = main.join(".git/worktrees/feature");
        std::fs::create_dir_all(&gitdir).unwrap();
        std::fs::create_dir_all(linked.join("src")).unwrap();
        std::fs::write(
            linked.join(".git"),
            format!("gitdir: {}\n", gitdir.display()),
        )
        .unwrap();
        std::fs::write(gitdir.join("commondir"), "../..\n").unwrap();

        let checked = check_folder(&linked.join("src"), &[]).unwrap();
        assert_eq!(checked.root.as_deref(), Some(main.as_path()));
        assert_eq!(checked.key(), linked);
        // It waits for its own checkout, not the main one holding it.
        let main_text = main.to_str().unwrap();
        let linked_text = linked.to_str().unwrap();
        assert_eq!(checked.holder([main_text].into_iter()), None);
        assert_eq!(
            checked
                .holder([main_text, linked_text].into_iter())
                .as_deref(),
            Some(linked_text)
        );
    }
}

#[cfg(test)]
mod shell_tests {
    use chasm_model::link::{Link, STABLE_SCHEME, open_link};
    use chasm_protocol::layout::{LayoutAction, LayoutRev, WorkspaceSelection};
    use chasm_protocol::{DaemonPhase, DaemonRow, Disposition, Row, SessionStatus, Topic};
    use gpui::{Entity, TestAppContext, VisualTestContext};

    use super::super::sidebar_view::tests::{index_events, mount};
    use super::super::tests::{ack, acted, last_acted, workspace_events_for_profile};
    use super::*;
    use crate::open_links::admit;
    use crate::sidebar::model::tests::{id, of, profile_row, project, session, worktree};
    use crate::sync::SyncHub;
    use crate::workspace::Selection;
    use chasm_core::app_instance::Admission;

    /// A window of profile "work", showing `repo`, a project with session
    /// 1, live, and session 2, archived.
    fn shown<'a>(
        cx: &'a mut TestAppContext,
        repo: &str,
    ) -> (Entity<Shell>, &'a mut VisualTestContext) {
        let (shell, cx) = mount(cx);
        cx.update(|_, cx| crate::open_folder::init(cx));
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let mut archived = of("work", session(2, repo, Some("p"), SessionStatus::Idle {}));
        if let Row::Session(s) = &mut archived {
            s.disposition = Some(Disposition::Archived { since_ms: 1 });
        }
        let rows = vec![
            Row::Daemon(DaemonRow {
                profiles: vec![profile_row("work", "Work"), profile_row("home", "Home")],
                phase: DaemonPhase::Ready {},
                harnesses: vec![],
                usage: vec![],
                plugin_problem: None,
                disk_full: false,
            }),
            of("work", project("p", "Repo", repo)),
            worktree("p", repo, Some("main"), true),
            of("work", session(1, repo, Some("p"), SessionStatus::Idle {})),
            archived,
        ];
        let selected = Row::WorkspaceSelection(WorkspaceSelection {
            rev: LayoutRev(1),
            worktree: Some(checkout("p", repo)),
        });
        let workspace = workspace_events_for_profile(cx, 0, vec![selected], Some("work".into()));
        hub.update(cx, |hub, cx| {
            let index = hub.handle(&Topic::Index {}).unwrap();
            hub.apply_events(index_events(index, true, 0, rows), cx);
            hub.apply_events(workspace, cx);
        });
        cx.run_until_parked();
        (shell, cx)
    }

    fn checkout(project: &str, path: &str) -> WorktreeRef {
        WorktreeRef {
            project: ProjectId(project.into()),
            path: path.into(),
        }
    }

    /// Hands `targets` to the app as one batch, as a second launch does.
    fn open(cx: &mut VisualTestContext, targets: Vec<Target>) {
        cx.update(|_, cx| {
            assert_eq!(admit(targets.len()), Admission::Taken);
            Queue::global(cx).update(cx, |q, cx| q.push(targets, cx));
        });
        cx.run_until_parked();
    }

    fn link(text: impl Into<String>) -> Target {
        Target::Link(text.into())
    }

    fn session_link(n: u8, turn: Option<u32>) -> Target {
        let mention = SessionMention {
            session: id(n),
            turn,
        };
        link(Link::Session(mention).format(STABLE_SCHEME).unwrap())
    }

    fn hint(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Option<String> {
        shell.read_with(cx, |s, _| s.hint.as_ref().map(|h| h.0.to_string()))
    }

    /// Whether every action sent since `from` only selects or registers:
    /// nothing starts an agent, sends a prompt, opens a shell or restores
    /// a session.
    fn only_navigates(cx: &mut VisualTestContext, from: usize) {
        for (_, action) in &acted(cx)[from..] {
            assert!(
                matches!(
                    action,
                    Action::OpenProject { .. }
                        | Action::KeepSidebarProjects { .. }
                        | Action::ListSidebarProject { .. }
                        | Action::Layout(
                            LayoutAction::SelectWorktree { .. }
                                | LayoutAction::OpenAgent { .. }
                                | LayoutAction::SelectPane { .. }
                        )
                ),
                "{action:?}"
            );
        }
    }

    #[gpui::test]
    fn a_session_link_opens_its_tab_at_its_turn(cx: &mut TestAppContext) {
        let (shell, cx) = shown(cx, "/repo");
        let from = acted(cx).len();
        open(cx, vec![session_link(1, Some(2))]);
        shell.read_with(cx, |shell, cx| {
            // A session outside every worktree shows by itself.
            assert_eq!(shell.selected(), Some(Selection::Agent(id(1))));
            let chat = shell.selected_chat().expect("its chat");
            // It waits for the turn before the next request.
            assert!(chat.read(cx).turn_pending());
            assert!(shell.opener.opening.is_some());
        });
        only_navigates(cx, from);
    }

    #[gpui::test]
    fn an_archived_session_shows_read_only_and_stays_archived(cx: &mut TestAppContext) {
        let (shell, cx) = shown(cx, "/repo");
        let from = acted(cx).len();
        open(cx, vec![session_link(2, None)]);
        shell.read_with(cx, |shell, cx| {
            let open = shell.archive.as_ref().expect("the archive page shows");
            assert_eq!(open.session, id(2));
            assert_eq!(
                open.chat.read(cx).fork_point(cx).err(),
                Some("The session is archived.")
            );
            assert!(shell.loose.is_none());
            assert!(shell.opener.opening.is_none());
            assert_eq!(shell.worktree, Some(checkout("p", "/repo")));
        });
        assert_eq!(acted(cx).len(), from, "{:?}", &acted(cx)[from..]);
        // Esc goes back to what was shown.
        shell.update(cx, |shell, cx| shell.close_page(cx));
        shell.read_with(cx, |shell, _| assert!(shell.archive.is_none()));
    }

    #[gpui::test]
    fn links_that_lead_nowhere_change_nothing_and_are_reported_together(cx: &mut TestAppContext) {
        let (shell, cx) = shown(cx, "/repo");
        let from = acted(cx).len();
        let other = format!("chasm-preview://session/{}", id(1));
        open(
            cx,
            vec![session_link(9, None), link("chasm://nowhere"), link(other)],
        );
        assert_eq!(
            hint(&shell, cx).as_deref(),
            Some("3 of 3 couldn't be opened. That session wasn't found. (and 2 more)")
        );
        assert_eq!(acted(cx).len(), from);
        shell.read_with(cx, |shell, _| {
            assert!(shell.opener.opening.is_none());
            assert_eq!(shell.worktree, Some(checkout("p", "/repo")));
            assert!(shell.loose.is_none() && !shell.page_open());
        });
        open(cx, vec![link("chasm-preview://open?path=%2Ftmp")]);
        assert_eq!(
            hint(&shell, cx).as_deref(),
            Some("That chasm-preview: link is for another Chasm installation.")
        );
    }

    #[gpui::test]
    fn a_folder_link_opens_a_known_checkout_at_once(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let repo = chasm_core::os::canonicalize(tmp.path())
            .unwrap()
            .join("repo");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let repo_text = repo.to_str().unwrap();
        let (shell, cx) = shown(cx, repo_text);
        let from = acted(cx).len();
        open(
            cx,
            vec![link(open_link(STABLE_SCHEME, &repo.join("src")).unwrap())],
        );
        shell.read_with(cx, |shell, _| assert!(shell.sheet.is_none()));
        let selected = last_acted(cx, |a| {
            matches!(a, Action::Layout(LayoutAction::SelectWorktree { .. }))
        });
        assert!(
            matches!(
                &selected,
                Some((_, Action::Layout(LayoutAction::SelectWorktree { worktree, .. })))
                    if *worktree == checkout("p", repo_text)
            ),
            "{selected:?}"
        );
        assert!(last_acted(cx, |a| matches!(a, Action::OpenProject { .. })).is_none());
        only_navigates(cx, from);
    }

    #[gpui::test]
    fn a_new_folder_link_asks_first_and_cancel_changes_nothing(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let base = chasm_core::os::canonicalize(tmp.path()).unwrap();
        let other = base.join("other");
        std::fs::create_dir_all(&other).unwrap();
        let (shell, cx) = shown(cx, "/repo");
        let from = acted(cx).len();
        let target = || link(open_link(STABLE_SCHEME, &other).unwrap());

        open(cx, vec![target()]);
        shell.read_with(cx, |shell, _| assert!(shell.sheet.is_some()));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        shell.read_with(cx, |shell, _| {
            assert!(shell.sheet.is_none());
            assert!(shell.opener.opening.is_none());
            assert_eq!(shell.worktree, Some(checkout("p", "/repo")));
        });
        assert_eq!(acted(cx).len(), from);

        open(cx, vec![target()]);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let (registered, action) =
            last_acted(cx, |a| matches!(a, Action::OpenProject { .. })).expect("registered");
        assert!(
            matches!(&action, Action::OpenProject { path } if Path::new(path) == other),
            "{action:?}"
        );
        let other_text = other.to_str().unwrap();
        ack(
            cx,
            registered,
            ActResult::Done {
                created: Some(Created::Project {
                    project: ProjectId("o".into()),
                    root: other_text.into(),
                }),
                draft_rev: None,
            },
        );
        // It shows once the index lists it.
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        hub.update(cx, |hub, cx| {
            let index = hub.handle(&Topic::Index {}).unwrap();
            let rows = vec![
                of("work", project("o", "Other", other_text)),
                worktree("o", other_text, None, true),
            ];
            hub.apply_events(index_events(index, false, 1, rows), cx);
        });
        cx.run_until_parked();
        let selected = last_acted(cx, |a| {
            matches!(a, Action::Layout(LayoutAction::SelectWorktree { .. }))
        });
        assert!(
            matches!(
                &selected,
                Some((_, Action::Layout(LayoutAction::SelectWorktree { worktree, .. })))
                    if *worktree == checkout("o", other_text)
            ),
            "{selected:?}"
        );
        // The sidebar shows only what it lists.
        let listed = last_acted(cx, |a| matches!(a, Action::ListSidebarProject { .. }));
        assert!(
            matches!(&listed, Some((_, Action::ListSidebarProject { project }))
                if project.0 == "o"),
            "{listed:?}"
        );
        only_navigates(cx, from);
    }

    #[cfg(unix)]
    #[gpui::test]
    fn a_folder_that_changes_after_the_user_agreed_is_asked_about_again(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let base = chasm_core::os::canonicalize(tmp.path()).unwrap();
        let (first, second, link_path) = (base.join("a"), base.join("b"), base.join("l"));
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        std::os::unix::fs::symlink(&first, &link_path).unwrap();
        let (shell, cx) = shown(cx, "/repo");
        let from = acted(cx).len();

        open(
            cx,
            vec![link(open_link(STABLE_SCHEME, &link_path).unwrap())],
        );
        let asked = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
            shell.read_with(cx, |shell, _| match &shell.opener.opening {
                Some(Opening {
                    stage: Stage::Confirming(checked),
                    ..
                }) => Some(checked.path.clone()),
                _ => None,
            })
        };
        assert_eq!(asked(&shell, cx), Some(first));
        std::fs::remove_file(&link_path).unwrap();
        std::os::unix::fs::symlink(&second, &link_path).unwrap();
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(asked(&shell, cx), Some(second));
        shell.read_with(cx, |shell, _| assert!(shell.sheet.is_some()));
        assert_eq!(acted(cx).len(), from, "{:?}", &acted(cx)[from..]);
    }

    #[gpui::test]
    fn a_dropped_folder_opens_without_asking(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let other = chasm_core::os::canonicalize(tmp.path()).unwrap();
        let (shell, cx) = shown(cx, "/repo");
        let from = acted(cx).len();
        open(
            cx,
            vec![
                Target::Folder(other.clone()),
                Target::Folder(other.join("gone")),
            ],
        );
        shell.read_with(cx, |shell, _| assert!(shell.sheet.is_none()));
        let registered = last_acted(cx, |a| matches!(a, Action::OpenProject { .. }));
        assert!(
            matches!(&registered, Some((_, Action::OpenProject { path })) if Path::new(path) == other),
            "{registered:?}"
        );
        only_navigates(cx, from);
    }
}
