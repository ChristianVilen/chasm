//! What is in the status bar: bringing the user's own items up to date with
//! chasmd, and what a click, a menu and a broken item's card ask for.

use chasm_config::{BarEntry, BarMove};
use chasm_model::status_bar::Focus;
use chasm_protocol::StatusItemAct;

use super::*;
use crate::sidebar::menu::StatusPick;
use crate::status_bar::bar::{Asked, Failure};
use crate::status_bar::label;

/// The most of a program's stderr a prompt quotes, in characters.
const QUOTED: usize = 2000;

/// What a chat opened to repair an item is filled in with.
fn fix_prompt(failure: &Failure) -> String {
    let mut prompt = format!(
        "My Chasm status bar item `{}` stopped working. Find out why and fix it.\n\n\
         Program: {}\nError: {}\n",
        failure.file, failure.path, failure.error
    );
    let stderr = failure.stderr.as_deref().unwrap_or_default().trim();
    if !stderr.is_empty() {
        let skip = stderr.chars().count().saturating_sub(QUOTED);
        let end: String = stderr.chars().skip(skip).collect();
        prompt.push_str(&format!(
            "\nThe end of what it wrote to stderr:\n\n````\n{end}\n````\n"
        ));
    }
    prompt.push_str("\nRun `chasm skill statusbar` first: it explains how these items work.");
    prompt
}

impl Shell {
    /// Hands the items on as chasmd has them now.
    pub(super) fn status_items_changed(&mut self, cx: &mut Context<Self>) {
        let hub = self.local_hub.clone();
        let hub = hub.read(cx);
        let Some((View::StatusBar(rows), _)) = hub.view(&self.status_topic) else {
            return;
        };
        let connected = hub.state().connected();
        if self.status_bar.read(cx).has(rows, connected) {
            return;
        }
        let rows = rows.clone();
        self.status_bar
            .update(cx, |bar, cx| bar.set_items(&rows, connected, cx));
    }

    /// Tells this machine's chasmd where the user is, for the items that
    /// ask: nowhere it has while they are on a server.
    pub(super) fn tell_focus(&self, cx: &mut Context<Self>) {
        if !self.active_host {
            return;
        }
        if !self.host.id().is_local() {
            return (self.local_hub).update(cx, |hub, _| hub.status_focus(Focus::default()));
        }
        if !self.loaded || !self.workspace_loaded {
            return;
        }
        let focus = match self.selected_worktree() {
            // Its worktree was removed, and another is about to be selected.
            None if self.stale.is_some() => return,
            None => Focus::default(),
            Some(at) => match self.model.worktree(&at) {
                Some((project, worktree)) => Focus {
                    project: Some(project.name.clone()),
                    path: Some(project.root.clone()),
                    worktree: (!worktree.folder).then(|| worktree.path.clone()),
                    branch: (!worktree.detached).then(|| worktree.label.clone()),
                },
                // Not listed yet.
                None => return,
            },
        };
        self.hub.update(cx, |hub, _| hub.status_focus(focus));
    }

    pub(super) fn status_bar_asked(&mut self, asked: &Asked, cx: &mut Context<Self>) {
        match asked {
            Asked::Act { file, act } => self.act_on_status_item(file, act.clone(), cx),
            Asked::Menu { entry, at } => {
                self.open_menu_at(MenuTarget::StatusBar(entry.clone()), *at, cx)
            }
            Asked::Fix(failure) => self.ask_to_fix(failure, cx),
            // The bar lists every machine's agents in each view.
            Asked::Open(target) if target.host != *self.host.id() => {
                cx.emit(super::WindowEvent::OpenOn(target.clone()));
            }
            Asked::Open(target) => {
                let selection = self.model.shown_as(target.value);
                self.sidebar_event(SidebarEvent::Select(selection), cx);
                self.reveal_line(selection, cx);
            }
        }
    }

    pub(super) fn status_bar_picked(
        &mut self,
        entry: BarEntry,
        pick: StatusPick,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match (pick, entry.program()) {
            (StatusPick::Open, Some(file)) => {
                let row = self.status_bar.read(cx).row(file);
                if let Some(path) = row.map(|r| r.path.clone()) {
                    self.edit_program(path, cx);
                }
            }
            (StatusPick::Restart, Some(file)) => {
                self.act_on_status_item(file, StatusItemAct::Restart {}, cx)
            }
            (StatusPick::Open | StatusPick::Restart, None) => {}
            (StatusPick::TurnOff, _) => {
                let action = Action::ArrangeStatusBar {
                    entry: entry.clone(),
                    to: BarMove::Hide {},
                };
                self.act_on_status_bar(action, cx, move |this, refused, cx| {
                    let name = label(&entry);
                    match refused {
                        Some(why) => this.refuse(format!("Couldn't turn off {name}: {why}"), cx),
                        // It is gone from the bar, and this says from where
                        // it returns.
                        None => this.toast(
                            format!("Turned off {name}. Turn it on again in Settings."),
                            None,
                            cx,
                        ),
                    }
                })
            }
            (StatusPick::Settings, _) => {
                self.open_settings_at(crate::settings::Section::StatusBar, window, cx)
            }
        }
    }

    fn act_on_status_item(&mut self, file: &str, act: StatusItemAct, cx: &mut Context<Self>) {
        let name = label(&BarEntry::Program(file.to_owned()));
        let failed = match act {
            StatusItemAct::Click { .. } => format!("{name} didn't get the click"),
            StatusItemAct::Restart {} => format!("Couldn't restart {name}"),
            StatusItemAct::Remove {} => format!("Couldn't remove {name}"),
        };
        let action = Action::StatusItem {
            file: file.to_owned(),
            act,
        };
        self.act_on_status_bar(action, cx, move |this, refused, cx| {
            if let Some(why) = refused {
                this.refuse(format!("{failed}: {why}"), cx);
            }
        })
    }

    /// Sends `action`, and calls `then` once chasmd answered, with why if it
    /// refused.
    fn act_on_status_bar(
        &mut self,
        action: Action,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Option<String>, &mut Context<Self>) + 'static,
    ) {
        if !self.local_hub.read(cx).state().connected() {
            return self.hint("chasmd isn't connected.", cx);
        }
        let this = cx.weak_entity();
        self.local_hub.update(cx, |hub, _| {
            hub.act_then(action, this, |this: &mut Self, _, result, cx| {
                let refused = match result {
                    ActResult::Rejected { reason } => Some(describe(&reason).to_string()),
                    ActResult::Done { .. } => None,
                };
                then(this, refused, cx)
            })
        });
    }

    fn refuse(&mut self, what: String, cx: &mut Context<Self>) {
        self.notice = Some(Notice::Failed(what));
        cx.notify();
    }

    /// Opens an item's program, which is on this machine, in the editor.
    pub(super) fn edit_program(&mut self, path: String, cx: &mut Context<Self>) {
        if !self.host.id().is_local() {
            return cx.emit(WindowEvent::EditProgram(path));
        }
        self.edit_file(path.into(), None, None, cx);
    }

    /// Opens a chat whose prompt, left for the user to send, asks to repair
    /// a broken item. It is on this machine, where the program is.
    pub(super) fn ask_to_fix(&mut self, failure: &Failure, cx: &mut Context<Self>) {
        if !self.host.id().is_local() {
            return cx.emit(WindowEvent::FixStatusItem(failure.clone()));
        }
        if !self.hub.read(cx).state().can_act() {
            return self.hint("chasmd isn't connected; no agent can start now.", cx);
        }
        let prefill = Prefill {
            harness: None,
            model: None,
            effort: None,
            prompt: fix_prompt(failure),
            worktree: false,
            issue: None,
            pull: None,
            send: false,
            last_picked: true,
        };
        self.new_agent_with_intent(AgentIntent::Prefill(Rc::new(prefill)), cx);
    }

    /// Escape closes an item's card before it reaches what has the keys.
    pub(super) fn esc_closes_status_card(
        &mut self,
        event: &KeyDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = &event.keystroke;
        if key.key == "escape"
            && !key.modifiers.modified()
            && self.status_bar.update(cx, |bar, cx| bar.escape(cx))
        {
            cx.stop_propagation();
        }
    }
}

#[cfg(test)]
mod tests {
    use chasm_client::Event;
    use chasm_config::BarLayout;
    use chasm_protocol::{Op, ServerMsg, SubId, Topic, TopicSnapshot};
    use gpui::{Entity, TestAppContext, VisualTestContext};

    use super::super::sidebar_view::tests::{index_events, mount};
    use super::*;

    /// A connected shell with no status bar items of its own.
    fn shell_with(cx: &mut TestAppContext) -> (Entity<Shell>, VisualTestContext) {
        let (shell, mut window_cx) = mount(cx);
        let cx = &mut window_cx;
        shell.update(cx, |shell, cx| {
            shell.bar_layout = BarLayout::default();
            shell.refresh_status(cx);
        });
        cx.run_until_parked_with_frame();
        let hub = shell.read_with(cx, |s, _| s.hub.clone());
        let index = hub.read_with(cx, |h, _| h.handle(&Topic::Index {}).unwrap());
        let handle = hub.read_with(cx, |h, _| h.handle(&Topic::StatusBar {}).unwrap());
        let sub = SubId(9);
        let body = TopicSnapshot::StatusBar { rows: Vec::new() };
        hub.update(cx, |hub, cx| {
            hub.apply_events(index_events(index, true, 0, Vec::new()), cx);
            hub.apply_events(
                vec![
                    Event::Resubscribed { handle, sub },
                    Event::Topic {
                        handle,
                        msg: ServerMsg::Snapshot { sub, seq: 0, body },
                    },
                ],
                cx,
            );
        });
        shell.update(cx, |shell, cx| {
            shell.workspace_loaded = true;
            shell.refresh_status(cx);
        });
        cx.run_until_parked_with_frame();
        (shell, window_cx)
    }

    #[gpui::test]
    fn chasmd_is_told_where_the_user_is(cx: &mut TestAppContext) {
        use super::super::tests::workspace_events;
        use crate::sidebar::model::tests::{project, worktree};
        use chasm_protocol::ProjectKind;

        let (shell, mut cx) = shell_with(cx);
        let cx = &mut cx;
        let hub = shell.read_with(cx, |s, _| s.hub.clone());
        let folder = |id: &str, name: &str, root: &str, kind| match project(id, name, root) {
            Row::Project(row) => Row::Project(chasm_protocol::ProjectRow { kind, ..row }),
            row => row,
        };
        let rows = vec![
            project("p", "chasm", "/code/chasm"),
            worktree("p", "/code/chasm", Some("main"), true),
            worktree("p", "/code/chasm__fix", Some("fix-login"), false),
            worktree("p", "/code/chasm__old", None, false),
            folder("f", "notes", "/notes", ProjectKind::Folder),
            worktree("f", "/notes", None, true),
            folder("h", "Home", "/Users/me", ProjectKind::Home),
            worktree("h", "/Users/me", None, true),
        ];
        hub.update(cx, |hub, cx| {
            let index = hub.handle(&Topic::Index {}).unwrap();
            hub.apply_events(index_events(index, false, 1, rows), cx);
        });
        let events = workspace_events(cx, 0, Vec::new());
        hub.update(cx, |hub, cx| hub.apply_events(events, cx));
        cx.run_until_parked_with_frame();
        let select = |seq, at: Option<(&str, &str)>, cx: &mut gpui::VisualTestContext| {
            let selection = Row::WorkspaceSelection(chasm_protocol::layout::WorkspaceSelection {
                rev: chasm_protocol::layout::LayoutRev(seq),
                worktree: at.map(|(project, path)| WorktreeRef {
                    project: ProjectId(project.into()),
                    path: path.into(),
                }),
            });
            let msg = ServerMsg::Delta {
                sub: SubId(2),
                seq,
                ops: vec![Op::Upsert(Box::new(selection))],
            };
            hub.update(cx, |hub, cx| {
                let handle = hub.handle(&Topic::Workspace {}).unwrap();
                hub.apply_events(vec![Event::Topic { handle, msg }], cx)
            });
            cx.run_until_parked_with_frame();
            hub.read_with(cx, |hub, _| hub.status_focuses().to_vec())
        };
        let some = |text: &str| Some(text.to_owned());
        for (seq, (at, focus)) in [
            (None, [None; 4]),
            (
                Some(("p", "/code/chasm")),
                [
                    Some("chasm"),
                    Some("/code/chasm"),
                    Some("/code/chasm"),
                    Some("main"),
                ],
            ),
            (
                Some(("p", "/code/chasm__fix")),
                [
                    Some("chasm"),
                    Some("/code/chasm"),
                    Some("/code/chasm__fix"),
                    Some("fix-login"),
                ],
            ),
            (
                Some(("p", "/code/chasm__old")),
                [
                    Some("chasm"),
                    Some("/code/chasm"),
                    Some("/code/chasm__old"),
                    None,
                ],
            ),
            (
                Some(("f", "/notes")),
                [Some("notes"), Some("/notes"), None, None],
            ),
            (
                Some(("h", "/Users/me")),
                [Some("Home"), Some("/Users/me"), None, None],
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let told = select(seq as u64 + 1, at, cx);
            let [project, path, worktree, branch] = focus.map(|text| text.and_then(some));
            let focus = Focus {
                project,
                path,
                worktree,
                branch,
            };
            assert_eq!((told.len(), told.last()), (seq + 1, Some(&focus)));
        }
        // A removed worktree is left for another, with nowhere in between.
        let told = select(7, Some(("p", "/code/chasm__gone")), cx);
        let left_for = told.last().and_then(|focus| focus.worktree.as_deref());
        assert_eq!((told.len(), left_for), (7, Some("/code/chasm")));
    }
}
