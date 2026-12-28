//! Open branch or PR…: goes to the worktree that has what was picked, or
//! makes one and shows its tab at once, an agent's or a shell's, while the
//! branch is fetched and checked out; its header says how far that is, and
//! what failed (see [`super::setup`]).
//!
//! One that never got a worktree says why in the banner, and leaves
//! nothing behind.

use super::*;
use crate::actions::worktree::operation;
use crate::branch_picker::{About, BranchPicker, Mode, Picked, PickerEvent};
use chasm_protocol::{FetchBody, FetchReq, WorktreeUpstream};

/// How long the hint that a pull request is looked up may show, whose
/// worktree can't be named before GitHub answers.
const LOOKUP: Duration = Duration::from_secs(120);

/// A branch being opened, until its worktree shows.
pub(super) struct Opening {
    project: ProjectId,
    /// What the user picked, as it is named to them.
    name: String,
    /// With an agent, rather than a shell alone.
    agent: bool,
    /// What the picker knew of it.
    about: Option<About>,
    /// A local branch, which may be behind what it tracks.
    local: bool,
    /// The selection it was picked over. One the user moved on from isn't
    /// taken away.
    over: (Option<WorktreeRef>, Option<Selection>),
    shown: bool,
}

impl Shell {
    /// Opens the picker on `project`, or on the one in view.
    pub(super) fn open_branches(
        &mut self,
        project: Option<ProjectId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_rename(cx);
        if self.modal_open() {
            return;
        }
        let project = project.or_else(|| {
            let in_view = self.selected_project().map(|p| p.id.clone());
            in_view.or_else(|| {
                let first = self.model.new_worktree_project(self.leaf_in_view())?;
                Some(first.id.clone())
            })
        });
        let Some(project) = project else {
            return;
        };
        // From the one asked for on, in the sidebar's order.
        let mut projects: Vec<ProjectId> = (self.all_projects(cx).projects.iter())
            .filter(|p| p.group.kind.is_git())
            .map(|p| p.group.id.clone())
            .collect();
        match projects.iter().position(|p| *p == project) {
            Some(at) => projects.rotate_left(at),
            None => projects.insert(0, project),
        }
        self.show_branch_picker(Mode::Open, projects, "", None, window, cx);
    }

    /// Opens the picker to fill in the form of `chat`, about `project`.
    pub(super) fn branch_for_form(
        &mut self,
        chat: gpui::WeakEntity<ChatView>,
        project: ProjectId,
        query: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_branch_picker(Mode::Form, vec![project], query, Some(chat), window, cx);
    }

    fn show_branch_picker(
        &mut self,
        mode: Mode,
        projects: Vec<ProjectId>,
        query: &str,
        form: Option<gpui::WeakEntity<ChatView>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let restore = window.focused(cx);
        let (hub, model) = (self.hub.clone(), self.model.clone());
        let view = cx.new(|cx| BranchPicker::new(hub, mode, model, projects, query, window, cx));
        self.host_picker(view, form, restore, window, cx);
    }

    /// Shows `view` over the window and does what is picked in it, for the
    /// form of the chat `form` if it was opened for one. Dismissed, it gives
    /// the keys back to `restore`.
    pub(super) fn host_picker(
        &mut self,
        view: Entity<BranchPicker>,
        form: Option<gpui::WeakEntity<ChatView>>,
        restore: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let events = cx.subscribe_in(
            &view,
            window,
            move |this, _, event: &PickerEvent, window, cx| {
                let Some(open) = this.chooser.take() else {
                    return;
                };
                let (PickerEvent::Picked { key, .. }
                | PickerEvent::Move { key, .. }
                | PickerEvent::Dismissed(key)) = event;
                // The key that ended it is still down: its repeats aren't
                // for what gets focus next.
                if let Some(key) = key {
                    this.prefix.held = Some(prefix::Held::new(key, window.modifiers()));
                }
                let back = (open.restore).filter(|_| open.over == this.leaf_in_view());
                match (event, &form) {
                    (PickerEvent::Picked { what, .. }, Some(chat)) => {
                        this.refocus = back;
                        let _ = chat.update(cx, |chat, cx| chat.branch_picked(what, cx));
                    }
                    (
                        PickerEvent::Picked {
                            project,
                            what,
                            about,
                            other,
                            ..
                        },
                        None,
                    ) => {
                        this.focus_selected = true;
                        this.open_branch(
                            project.clone(),
                            what.clone(),
                            about.as_deref().cloned(),
                            !other,
                            cx,
                        );
                    }
                    (
                        PickerEvent::Move {
                            session,
                            to,
                            with_changes,
                            ..
                        },
                        _,
                    ) => {
                        match back {
                            Some(handle) => this.refocus = Some(handle),
                            None => this.focus_selected = true,
                        }
                        this.move_session(*session, to.clone(), *with_changes, cx);
                    }
                    (PickerEvent::Dismissed(_), _) => match back {
                        Some(handle) => this.refocus = Some(handle),
                        None => this.focus_selected = true,
                    },
                }
                this.mark_seen();
                cx.notify();
            },
        );
        self.chooser = Some(keys::Open::new(
            view.into(),
            restore,
            self.leaf_in_view(),
            events,
        ));
        cx.notify();
    }

    /// Goes to what was picked in `project`, or makes its worktree.
    fn open_branch(
        &mut self,
        project: ProjectId,
        what: Picked,
        about: Option<About>,
        agent: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.lists_current(cx) {
            return self.hint(commands::CHASMD_AWAY, cx);
        }
        let (name, pr, label, local) = match what {
            Picked::Worktree(worktree) => {
                match agent {
                    true => self.select_worktree(worktree.clone(), cx),
                    false => self.new_shell(worktree.clone(), cx),
                }
                return self.say_if_behind(worktree, cx);
            }
            Picked::Branch(b) => (b.name.clone(), None, b.name, b.remote.is_none()),
            Picked::Pull(p) => {
                let label = format!("#{}", p.number);
                (String::new(), Some(p.url), label, false)
            }
            Picked::New(name) => (name.clone(), None, name, false),
        };
        let action = Action::CreateWorktree {
            start: None,
            harness: self.new_harness(Some(&project), cx),
            project: project.clone(),
            name,
            base: None,
            pr,
            prompt: None,
            attachments: Vec::new(),
            agent,
            from: None,
            issue: None,
            issue_title: None,
            model: None,
            effort: None,
            mode: None,
            last_picked: agent,
        };
        self.notice = None;
        if matches!(&action, Action::CreateWorktree { pr: Some(_), .. }) {
            self.hint_for(format!("Looking up {label}…"), LOOKUP, cx);
        }
        let id = self.act_then(action, cx, Self::branch_opened);
        self.note_create(id);
        match agent {
            true => {
                let says = format!("Opening {label}…");
                self.await_chat(Some(id), ChatAhead::of(says), Spot::Tab, cx);
            }
            false => self.await_terminal(id, cx),
        }
        let opening = Opening {
            project,
            name: label,
            agent,
            about,
            local,
            over: (self.worktree.clone(), self.selected()),
            shown: false,
        };
        self.branches_opening.insert(id, opening);
    }

    /// Shows the branches being opened whose worktree is listed now.
    pub(super) fn show_opened_branches(&mut self, cx: &mut Context<Self>) {
        if self.branches_opening.is_empty() {
            return;
        }
        let hub = self.hub.read(cx);
        let ready: Vec<_> = (self.branches_opening.iter())
            .filter(|(_, o)| !o.shown)
            .filter_map(|(id, o)| {
                let row = operation(hub, &self.index, *id)?;
                let worktree = WorktreeRef {
                    project: o.project.clone(),
                    path: row.path.clone(),
                };
                let made = match o.agent {
                    true => row.session.is_some(),
                    false => self.model.worktree(&worktree).is_some(),
                };
                made.then_some((*id, worktree, row.session))
            })
            .collect();
        for (id, worktree, session) in ready {
            self.show_opened(id, worktree, session, cx);
        }
    }

    fn show_opened(
        &mut self,
        id: ActionId,
        worktree: WorktreeRef,
        session: Option<SessionId>,
        cx: &mut Context<Self>,
    ) {
        let here = (self.worktree.clone(), self.selected());
        let paged = self.page_open();
        let Some(opening) = self.branches_opening.get_mut(&id) else {
            return;
        };
        if std::mem::replace(&mut opening.shown, true) {
            return;
        }
        let (agent, local) = (opening.agent, opening.local);
        if let (Some(session), Some(about)) = (session, opening.about.take()) {
            self.about.insert(session, about);
        }
        let stayed = opening.over == here && !paged;
        let name = opening.name.clone();
        self.hint = None;
        match session {
            Some(session) => self.chat_made(id, session),
            None => self.goes_on(id),
        }
        if !stayed {
            // A shell alone is still wanted once the user gets there.
            if !agent {
                self.place_shell(&worktree, None, cx);
            }
            self.toast(format!("Opening {name}"), None, cx);
        } else {
            self.focus_selected = true;
            let line = match session {
                Some(session) => sidebar::RevealTarget::Selection(Selection::Agent(session)),
                None => sidebar::RevealTarget::Worktree(worktree.clone()),
            };
            let line = sidebar::Reveal::of(line).under(worktree.project.clone());
            self.reveal_in_project(line, cx);
            match (agent, session) {
                (true, Some(session)) => self.show(Selection::Agent(session), cx),
                (true, None) => self.select_worktree(worktree.clone(), cx),
                (false, _) => self.new_shell(worktree.clone(), cx),
            }
        }
        if local {
            self.say_if_behind(worktree, cx);
        }
        cx.notify();
    }

    /// chasmd answered the create `id`, after its setup ended or stopped.
    fn branch_opened(&mut self, id: ActionId, result: ActResult, cx: &mut Context<Self>) {
        let Some(opening) = self.branches_opening.get(&id) else {
            return;
        };
        let (project, name, shown) = (opening.project.clone(), opening.name.clone(), opening.shown);
        match result {
            ActResult::Done {
                created: Some(Created::Worktree { path, session, .. }),
                ..
            } => self.show_opened(id, WorktreeRef { project, path }, session, cx),
            ActResult::Done { .. } => {
                self.hint = None;
                self.ask_refused(id, cx);
            }
            ActResult::Rejected { reason } => {
                let failed = operation(self.hub.read(cx), &self.index, id)
                    .map(|row| (row.path.clone(), row.attempt, row.session));
                // The header of its tab says it, unless the worktree went
                // for it: then nothing is left to say it.
                if shown && failed.is_some() {
                    self.branches_opening.remove(&id);
                    return;
                }
                self.hint = None;
                if let Some((path, attempt, session)) = failed {
                    let worktree = WorktreeRef { project, path };
                    if self.model.worktree(&worktree).is_some() {
                        self.show_opened(id, worktree, session, cx);
                        self.branches_opening.remove(&id);
                        return;
                    }
                    let action = Action::DismissWorktreeOp { op: id, attempt };
                    self.hub.update(cx, |hub, _| hub.act(action));
                }
                let why = match &reason {
                    Rejection::WorktreeFailed(failure) => failure.message.clone(),
                    reason => describe(reason),
                };
                self.notice = Some(Notice::Failed(format!("Couldn't open {name}: {why}")));
                self.ask_refused(id, cx);
                self.say_unsent(cx);
            }
        }
        self.branches_opening.remove(&id);
        cx.notify();
    }

    /// Says once that `worktree`'s branch is behind what it tracks, as git
    /// last fetched it. It is left as it is.
    fn say_if_behind(&mut self, worktree: WorktreeRef, cx: &mut Context<Self>) {
        let me = cx.weak_entity();
        self.hub.update(cx, |hub, _| {
            hub.fetch_then(
                FetchReq::InspectWorktree { worktree },
                me,
                |this: &mut Self, _, body, cx| {
                    let Ok(FetchBody::InspectWorktree { inspection }) = body else {
                        return;
                    };
                    if let WorktreeUpstream::Tracking { name, behind, .. } = &inspection.upstream
                        && *behind > 0
                    {
                        let branch = inspection.branch.as_deref().unwrap_or("The branch");
                        let commits = if *behind == 1 { "commit" } else { "commits" };
                        this.toast(
                            format!("{branch} is {behind} {commits} behind {name}"),
                            None,
                            cx,
                        );
                    }
                },
            )
        });
    }
}

#[cfg(test)]
mod tests {
    use chasm_protocol::layout::{LayoutRev, WorkspaceSelection};
    use chasm_protocol::{
        CheckoutBranch, FetchError, FetchId, Key, OpenPullRequest, ProjectKind, ServerMsg,
        TopicSnapshot, WorktreeFailure, WorktreeOpState, WorktreeStage,
    };
    use gpui::{TestAppContext, VisualTestContext};

    use super::super::sidebar_view::tests::{index_events, mount};
    use super::super::tests::{ack, id, index_delta, last_acted, workspace_events};
    use super::*;
    use crate::sidebar::model::tests::{self as model_tests, project, worktree};

    fn at(path: &str) -> WorktreeRef {
        WorktreeRef {
            project: ProjectId("p".into()),
            path: path.into(),
        }
    }

    fn base_rows() -> Vec<Row> {
        let mut folder = project("f", "Notes", "/notes");
        if let Row::Project(p) = &mut folder {
            p.kind = ProjectKind::Folder;
        }
        vec![
            project("p", "Repo", "/repo"),
            worktree("p", "/repo", Some("main"), true),
            worktree("p", "/has", Some("has"), false),
            project("q", "Other", "/other"),
            worktree("q", "/other", Some("trunk"), true),
            folder,
        ]
    }

    /// A window on `/repo`, with two git projects and a folder listed.
    fn shown(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
        let (shell, cx) = mount(cx);
        cx.update(|_, cx| crate::chooser::init(cx));
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let selected = Row::WorkspaceSelection(WorkspaceSelection {
            rev: LayoutRev(1),
            worktree: Some(at("/repo")),
        });
        let mut workspace = workspace_events(cx, 0, vec![selected]);
        for event in &mut workspace {
            if let chasm_client::Event::Topic {
                msg:
                    ServerMsg::Snapshot {
                        body:
                            TopicSnapshot::Workspace {
                                sidebar_projects, ..
                            },
                        ..
                    },
                ..
            } = event
            {
                *sidebar_projects = ["p", "f", "q"].map(|p| ProjectId(p.into())).to_vec();
            }
        }
        hub.update(cx, |hub, cx| {
            let index = hub.handle(&Topic::Index {}).unwrap();
            hub.apply_events(index_events(index, true, 0, base_rows()), cx);
            hub.apply_events(workspace, cx);
        });
        cx.run_until_parked();
        (shell, cx)
    }

    fn branch(name: &str, remote: Option<&str>, at_ms: Option<i64>) -> CheckoutBranch {
        CheckoutBranch {
            name: name.into(),
            remote: remote.map(str::to_owned),
            author: "Ada".into(),
            at_ms,
        }
    }

    fn branches() -> Vec<CheckoutBranch> {
        vec![
            branch("origin/fix/search", Some("origin"), Some(3)),
            branch("has", None, Some(2)),
            branch("main", None, Some(1)),
        ]
    }

    fn pull(number: u64, branch: &str, fork: &str, local: Option<&str>) -> OpenPullRequest {
        OpenPullRequest {
            number,
            url: format!("https://github.com/o/r/pull/{number}"),
            title: format!("Title {number}"),
            author: "ada".into(),
            draft: false,
            checks: None,
            review_requested: false,
            branch: branch.into(),
            fork: fork.into(),
            local: local.map(str::to_owned),
            updated_ms: Some(i64::try_from(number).unwrap()),
        }
    }

    /// The last fetch asked that `is` holds for.
    fn asked(cx: &mut VisualTestContext, is: impl Fn(&FetchReq) -> bool) -> Option<FetchId> {
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        hub.read_with(cx, |hub, _| {
            (hub.asked().iter().rev()).find_map(|(id, req)| is(req).then_some(*id))
        })
    }

    fn answer(cx: &mut VisualTestContext, req: FetchId, body: Result<FetchBody, FetchError>) {
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        hub.update(cx, |hub, cx| hub.answer(req, body, cx));
        cx.run_until_parked();
    }

    fn listing(project: &str, remotes: bool) -> impl Fn(&FetchReq) -> bool + '_ {
        move |req| {
            matches!(req, FetchReq::CheckoutBranches { project: p, ask_remotes }
                if p.0 == project && *ask_remotes == remotes)
        }
    }

    fn tell(
        cx: &mut VisualTestContext,
        remotes: bool,
        github: bool,
        branches: Vec<CheckoutBranch>,
        unreachable: &[&str],
    ) {
        let req = asked(cx, listing("p", remotes)).expect("branches asked");
        let body = FetchBody::CheckoutBranches {
            github,
            base: None,
            branches,
            unreachable: unreachable.iter().map(|r| (*r).to_owned()).collect(),
        };
        answer(cx, req, Ok(body));
    }

    fn open(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Entity<BranchPicker> {
        shell.update_in(cx, |s, window, cx| {
            // Test keys are never let go of.
            s.prefix.held = None;
            s.open_branches(None, window, cx)
        });
        cx.run_until_parked();
        picker(shell, cx).expect("picker open")
    }

    fn picker(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Option<Entity<BranchPicker>> {
        shell.read_with(cx, |s, _| {
            let open = s.chooser.as_ref()?;
            open.view.clone().downcast::<BranchPicker>().ok()
        })
    }

    fn lit(picker: &Entity<BranchPicker>, cx: &mut VisualTestContext) -> Option<String> {
        picker.read_with(cx, |p, _| p.highlighted())
    }

    fn created(cx: &mut VisualTestContext) -> Option<(ActionId, String, Option<String>, bool)> {
        let (id, action) = last_acted(cx, |a| matches!(a, Action::CreateWorktree { .. }))?;
        let Action::CreateWorktree {
            name, pr, agent, ..
        } = action
        else {
            unreachable!()
        };
        Some((id, name, pr, agent))
    }

    /// `ctrl-n` rather than the arrow: both move, and this one is no
    /// editor's.
    fn press(cx: &mut VisualTestContext, keys: &str) {
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
    }

    const OTHER: &str = chasm_editor::secondary!("enter");

    #[gpui::test]
    fn a_branch_without_a_worktree_opens_with_an_agent_or_a_shell(cx: &mut TestAppContext) {
        let (shell, cx) = shown(cx);
        for (key, with_agent) in [("enter", true), (OTHER, false)] {
            let view = open(&shell, cx);
            tell(cx, false, false, branches(), &[]);
            press(cx, "s e a r c h");
            assert_eq!(lit(&view, cx).as_deref(), Some("origin/fix/search"));
            press(cx, key);
            assert!(picker(&shell, cx).is_none());
            let (id, name, pr, agent) = created(cx).unwrap();
            assert_eq!((name.as_str(), pr), ("origin/fix/search", None));
            assert_eq!(agent, with_agent);
            let reason = Rejection::NotFound {};
            ack(cx, id, ActResult::Rejected { reason });
        }
        shell.read_with(cx, |s, _| {
            assert!(matches!(&s.notice, Some(Notice::Failed(t))
                if t.starts_with("Couldn't open origin/fix/search: ")));
            assert!(s.branches_opening.is_empty());
        });
    }

    #[gpui::test]
    fn a_branch_with_a_worktree_goes_to_it_or_adds_a_shell(cx: &mut TestAppContext) {
        let (shell, cx) = shown(cx);
        for (key, shells) in [("enter", 0), (OTHER, 1)] {
            let view = open(&shell, cx);
            tell(cx, false, false, branches(), &[]);
            press(cx, "h a s");
            assert_eq!(lit(&view, cx).as_deref(), Some("has"));
            press(cx, key);
            assert!(created(cx).is_none());
            let hub = cx.update(|_, cx| SyncHub::global(cx));
            let placed = hub.read_with(cx, |hub, _| {
                (hub.acted().iter())
                    .filter(|(_, a)| {
                        matches!(
                            a,
                            Action::Layout(LayoutAction::Place {
                                resource: PlaceResource::Shell { .. },
                                ..
                            })
                        )
                    })
                    .count()
            });
            assert_eq!(placed, shells);
        }
        // Behind what it tracks, it says so and stays as it is.
        let req = asked(
            cx,
            |r| matches!(r, FetchReq::InspectWorktree { worktree } if *worktree == at("/has")),
        );
        let inspection = serde_json::from_value(serde_json::json!({
            "path": "/has", "branch": "has", "unpushed_count": 0, "token": "t",
            "upstream": {"Tracking": {"name": "origin/has", "ahead": 0, "behind": 2}},
        }))
        .unwrap();
        answer(
            cx,
            req.unwrap(),
            Ok(FetchBody::InspectWorktree { inspection }),
        );
        shell.read_with(cx, |s, _| {
            let said: Vec<_> = (s.toasts.toasts.iter())
                .map(|t| t.text.to_string())
                .collect();
            assert_eq!(said, ["has is 2 commits behind origin/has"]);
        });
    }

    #[gpui::test]
    fn enter_alone_never_makes_a_branch(cx: &mut TestAppContext) {
        let (shell, cx) = shown(cx);
        let view = open(&shell, cx);
        // Not while the list loads either.
        press(cx, "n e w enter");
        tell(cx, false, false, branches(), &[]);
        tell(cx, true, false, branches(), &[]);
        assert_eq!(lit(&view, cx), None);
        press(cx, "enter");
        press(cx, OTHER);
        assert!(created(cx).is_none());
        assert!(picker(&shell, cx).is_some());
        press(cx, "down enter");
        let (_, name, _, agent) = created(cx).unwrap();
        assert_eq!((name.as_str(), agent), ("new", true));
    }

    #[gpui::test]
    fn the_highlight_stays_on_its_row_as_results_arrive(cx: &mut TestAppContext) {
        let (shell, cx) = shown(cx);
        let view = open(&shell, cx);
        tell(cx, false, true, branches(), &[]);
        press(cx, "down");
        assert_eq!(lit(&view, cx).as_deref(), Some("has"));
        let mut now = branches();
        now.insert(0, branch("origin/late", Some("origin"), None));
        tell(cx, true, true, now, &["upstream"]);
        assert_eq!(lit(&view, cx).as_deref(), Some("has"));
        let req = asked(cx, |r| matches!(r, FetchReq::PullRequests { .. })).unwrap();
        let body = FetchBody::PullRequests {
            repo: "o/r".into(),
            remote: "origin".into(),
            pulls: vec![pull(900, "patch", "fork", None)],
        };
        answer(cx, req, Ok(body));
        assert_eq!(lit(&view, cx).as_deref(), Some("has"));
        view.read_with(cx, |p, _| {
            assert_eq!(
                p.names(),
                [
                    "origin/late",
                    "fork:patch",
                    "origin/fix/search",
                    "has",
                    "main"
                ]
            );
        });
        // A fork's opens as the pull request it is.
        press(cx, "p a t c h enter");
        let (_, name, pr, _) = created(cx).unwrap();
        assert_eq!(name, "");
        assert_eq!(pr.as_deref(), Some("https://github.com/o/r/pull/900"));
    }

    #[gpui::test]
    fn tab_lists_the_next_git_project(cx: &mut TestAppContext) {
        let (shell, cx) = shown(cx);
        let view = open(&shell, cx);
        tell(cx, false, false, branches(), &[]);
        press(cx, "tab");
        // The folder between them has no branches.
        let req = asked(cx, listing("q", false)).expect("the other project's asked");
        view.read_with(cx, |p, _| assert!(p.names().is_empty()));
        let body = FetchBody::CheckoutBranches {
            github: false,
            base: None,
            branches: vec![branch("side", None, Some(1))],
            unreachable: Vec::new(),
        };
        answer(cx, req, Ok(body));
        press(cx, "enter");
        let (_, action) = last_acted(cx, |a| matches!(a, Action::CreateWorktree { .. })).unwrap();
        let Action::CreateWorktree { project, name, .. } = action else {
            unreachable!()
        };
        assert_eq!((project.0.as_str(), name.as_str()), ("q", "side"));
    }

    #[gpui::test]
    fn a_folder_project_says_it_needs_git(cx: &mut TestAppContext) {
        let (shell, cx) = shown(cx);
        shell.update_in(cx, |s, window, cx| {
            s.worktree = Some(WorktreeRef {
                project: ProjectId("f".into()),
                path: "/notes".into(),
            });
            s.run(prefix::Cmd::OpenBranch, window, cx);
        });
        assert!(picker(&shell, cx).is_none());
        shell.read_with(cx, |s, _| {
            let (hint, _) = s.hint.as_ref().expect("a reason");
            assert!(hint.contains("not a git repository"), "{hint}");
        });
    }

    fn setup_row(id: ActionId, state: WorktreeOpState) -> Row {
        Row::WorktreeOp(Box::new(model_tests::setup_row(id, "/new", state)))
    }

    fn deliver(cx: &mut VisualTestContext, seq: u64, rows: Vec<Row>) {
        let upsert = |row| chasm_protocol::Op::Upsert(Box::new(row));
        index_delta(cx, seq, rows.into_iter().map(upsert).collect());
    }

    fn remove(cx: &mut VisualTestContext, seq: u64, keys: Vec<Key>) {
        index_delta(
            cx,
            seq,
            keys.into_iter().map(chasm_protocol::Op::Remove).collect(),
        );
    }

    fn shell_in(cx: &mut VisualTestContext, path: &str) -> bool {
        last_acted(cx, |a| {
            matches!(a, Action::Layout(LayoutAction::Place {
                target,
                resource: PlaceResource::Shell { .. },
                ..
            }) if target.worktree == at(path))
        })
        .is_some()
    }

    #[gpui::test]
    fn a_shell_opens_at_once_and_a_later_failure_is_its_header_s(cx: &mut TestAppContext) {
        let (shell, cx) = shown(cx);
        open(&shell, cx);
        tell(cx, false, false, branches(), &[]);
        press(cx, OTHER);
        let (id, ..) = created(cx).unwrap();
        deliver(cx, 1, vec![setup_row(id, WorktreeOpState::Running {})]);
        assert!(!shell_in(cx, "/new"));
        deliver(
            cx,
            2,
            vec![worktree("p", "/new", Some("fix/search"), false)],
        );
        assert!(shell_in(cx, "/new"));
        let failure = WorktreeFailure {
            stage: WorktreeStage::Hook,
            message: "npm install failed".into(),
            exit_code: Some(1),
            output: String::new(),
            truncated: false,
        };
        let reason = Rejection::WorktreeFailed(failure);
        ack(cx, id, ActResult::Rejected { reason });
        shell.read_with(cx, |s, _| {
            assert_eq!(s.notice, None);
            assert!(s.branches_opening.is_empty());
        });
    }

    #[gpui::test]
    fn a_checkout_that_fails_says_why_and_is_put_away(cx: &mut TestAppContext) {
        let (shell, cx) = shown(cx);
        open(&shell, cx);
        tell(cx, false, false, branches(), &[]);
        press(cx, "enter");
        let (id, ..) = created(cx).unwrap();
        let failure = WorktreeFailure {
            stage: WorktreeStage::Create,
            message: "it is gone".into(),
            exit_code: None,
            output: String::new(),
            truncated: false,
        };
        let state = WorktreeOpState::Failed {
            failure: failure.clone(),
        };
        deliver(cx, 1, vec![setup_row(id, state)]);
        let reason = Rejection::WorktreeFailed(failure);
        ack(cx, id, ActResult::Rejected { reason });
        shell.read_with(cx, |s, _| {
            let said = Notice::Failed("Couldn't open origin/fix/search: it is gone".into());
            assert_eq!(s.notice, Some(said));
        });
        assert!(
            last_acted(
                cx,
                |a| matches!(a, Action::DismissWorktreeOp { op, .. } if *op == id)
            )
            .is_some()
        );
    }

    /// Its tab was shown, then the worktree went, as when the remote no
    /// longer has the branch: no header is left to say it.
    #[gpui::test]
    fn a_shown_one_that_was_undone_says_why_unless_the_user_did_it(cx: &mut TestAppContext) {
        let (shell, cx) = shown(cx);
        for (seq, cancelled) in [(1, false), (4, true)] {
            open(&shell, cx);
            tell(cx, false, false, branches(), &[]);
            press(cx, OTHER);
            let (create, ..) = created(cx).unwrap();
            let Row::WorktreeOp(mut op) = setup_row(create, WorktreeOpState::Running {}) else {
                unreachable!()
            };
            op.placed = true;
            let line = worktree("p", "/new", Some("fix/search"), false);
            deliver(cx, seq, vec![Row::WorktreeOp(op.clone()), line]);
            assert!(shell_in(cx, "/new"));
            if cancelled {
                shell.update(cx, |s, cx| s.undo_create(&op, cx));
            }
            let gone = [
                Key::WorktreeOp { id: create },
                Key::Worktree {
                    project: ProjectId("p".into()),
                    path: "/new".into(),
                },
            ];
            remove(cx, seq + 1, gone.to_vec());
            let failure = WorktreeFailure {
                stage: WorktreeStage::Create,
                message: "origin has no fix/search".into(),
                exit_code: None,
                output: String::new(),
                truncated: false,
            };
            let reason = Rejection::WorktreeFailed(failure);
            ack(cx, create, ActResult::Rejected { reason });
            let why = "Couldn't open origin/fix/search: origin has no fix/search";
            let said = (!cancelled).then(|| Notice::Failed(why.into()));
            shell.read_with(cx, |s, _| assert_eq!(s.notice, said));
        }
    }

    #[gpui::test]
    fn moving_on_while_it_opens_keeps_the_user_where_they_are(cx: &mut TestAppContext) {
        let (shell, cx) = shown(cx);
        open(&shell, cx);
        tell(cx, false, false, branches(), &[]);
        press(cx, "enter");
        let (create, ..) = created(cx).unwrap();
        shell.update(cx, |s, _| s.worktree = Some(at("/has")));
        let created = Some(Created::Worktree {
            path: "/new".into(),
            session: Some(id(4)),
            existing: false,
        });
        ack(
            cx,
            create,
            ActResult::Done {
                created,
                draft_rev: None,
            },
        );
        shell.read_with(cx, |s, _| {
            assert_eq!(s.worktree, Some(at("/has")));
            assert_eq!(s.loose, None);
            assert_eq!(s.toasts.toasts.iter().count(), 1);
        });
    }
}
