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
            Asked::Open(session) if session.host != *self.host.id() => {
                cx.emit(super::WindowEvent::OpenSession(session.clone()));
            }
            Asked::Open(session) => {
                let selection = Selection::Agent(session.value);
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
    use std::cell::Cell;

    use chasm_client::Event;
    use chasm_config::BarLayout;
    use chasm_model::status_bar::read;
    use chasm_protocol::{
        Op, ServerMsg, StatusItemRow, StatusItemState, SubId, Topic, TopicSnapshot,
    };
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, point, px, size};

    use super::super::sidebar_view::tests::{index_events, mount};
    use super::*;
    use crate::status_bar::tests::RENDERS as BAR;

    fn item(file: &str, line: &str) -> StatusItemRow {
        let picture = read(line, &|_: &str| Err("no files here".to_owned()))
            .unwrap()
            .picture;
        StatusItemRow {
            file: file.into(),
            path: format!("/Users/me/.config/chasm/statusbar/{file}"),
            state: StatusItemState::Running { since_ms: 0 },
            picture: Some(Box::new(picture)),
            printed_ms: Some(1),
            warnings: Vec::new(),
        }
    }

    fn broken(file: &str) -> StatusItemRow {
        StatusItemRow {
            state: StatusItemState::Failed {
                error: "exited with 1: KeyError: 'cpu'".into(),
                stderr: Some("Traceback\nKeyError: 'cpu'".into()),
                again_ms: None,
            },
            picture: None,
            printed_ms: None,
            ..item(file, r#"{"bar": ["x"]}"#)
        }
    }

    /// A connected shell whose status bar items are `rows`, at the left of
    /// the bar after what is there usually.
    fn shell_with(
        cx: &mut TestAppContext,
        rows: Vec<StatusItemRow>,
    ) -> (Entity<Shell>, &mut VisualTestContext) {
        let (shell, cx) = mount(cx);
        let listed = rows.iter().map(|row| BarEntry::Program(row.file.clone()));
        let mut layout = BarLayout::default();
        layout.left.extend(listed);
        arrange(&shell, layout, cx);
        let hub = shell.read_with(cx, |s, _| s.hub.clone());
        let index = hub.read_with(cx, |h, _| h.handle(&Topic::Index {}).unwrap());
        let handle = hub.read_with(cx, |h, _| h.handle(&Topic::StatusBar {}).unwrap());
        let sub = SubId(9);
        let rows = rows
            .into_iter()
            .map(|row| Row::StatusItem(Box::new(row)))
            .collect();
        let body = TopicSnapshot::StatusBar { rows };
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
        cx.run_until_parked();
        (shell, cx)
    }

    fn arrange(shell: &Entity<Shell>, layout: BarLayout, cx: &mut VisualTestContext) {
        shell.update(cx, |shell, cx| {
            shell.bar_layout = layout;
            shell.refresh_status(cx);
        });
        cx.run_until_parked();
    }

    fn layout(left: &str, right: &str) -> BarLayout {
        let side = |names: &str| {
            names
                .split_whitespace()
                .map(|n| n.parse().unwrap())
                .collect()
        };
        BarLayout {
            left: side(left),
            right: side(right),
        }
    }

    fn change(shell: &Entity<Shell>, seq: u64, row: StatusItemRow, cx: &mut VisualTestContext) {
        let hub = shell.read_with(cx, |s, _| s.hub.clone());
        let handle = hub.read_with(cx, |h, _| h.handle(&Topic::StatusBar {}).unwrap());
        let ops = vec![Op::Upsert(Box::new(Row::StatusItem(Box::new(row))))];
        let msg = ServerMsg::Delta {
            sub: SubId(9),
            seq,
            ops,
        };
        hub.update(cx, |hub, cx| {
            hub.apply_events(vec![Event::Topic { handle, msg }], cx)
        });
        cx.run_until_parked();
    }

    /// chasmd refuses what was asked last.
    fn refuse(shell: &Entity<Shell>, why: &str, cx: &mut VisualTestContext) {
        let hub = shell.read_with(cx, |s, _| s.hub.clone());
        let reason = Rejection::BadStatusItem { reason: why.into() };
        hub.update(cx, |hub, cx| {
            let ack = Event::Ack {
                action_id: hub.acted().last().unwrap().0,
                result: ActResult::Rejected { reason },
            };
            hub.apply_events(vec![ack], cx);
        });
        cx.run_until_parked();
    }

    fn rest_on(selector: &'static str, cx: &mut VisualTestContext) {
        let at = cx.debug_bounds(selector).expect(selector).center();
        cx.simulate_mouse_move(at, None, Modifiers::default());
        cx.executor().advance_clock(Duration::from_millis(600));
        cx.run_until_parked();
    }

    #[gpui::test]
    fn chasmd_is_told_where_the_user_is(cx: &mut TestAppContext) {
        use super::super::tests::workspace_events;
        use crate::sidebar::model::tests::{project, worktree};
        use chasm_protocol::ProjectKind;

        let (shell, cx) = shell_with(cx, Vec::new());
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
        cx.run_until_parked();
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
            cx.run_until_parked();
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

    /// Hands `rows` on as the next of the index's changes.
    fn index(shell: &Entity<Shell>, seq: u64, rows: Vec<Row>, cx: &mut VisualTestContext) {
        let hub = shell.read_with(cx, |s, _| s.hub.clone());
        hub.update(cx, |hub, cx| {
            let index = hub.handle(&Topic::Index {}).unwrap();
            hub.apply_events(index_events(index, false, seq, rows), cx);
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn the_agents_item_opens_a_card_whose_rows_open_agents(cx: &mut TestAppContext) {
        use crate::sidebar::model::tests::{id, project, worktree};
        use crate::status_bar::agents::tests::{agent, asks};
        use chasm_protocol::SessionStatus;

        let (shell, cx) = shell_with(cx, Vec::new());
        let rows = vec![
            project("p", "acme", "/acme"),
            worktree("p", "/acme", Some("main"), true),
            agent(1, SessionStatus::Idle {}, None),
            agent(2, SessionStatus::Idle {}, None),
        ];
        index(&shell, 1, rows, cx);
        assert!(cx.debug_bounds("agents-need-you").is_none());
        rest_on("status-part-agents", cx);
        assert!(cx.debug_bounds("status-agents-quiet").is_some());
        assert!(cx.debug_bounds("status-agents-idle").is_some());

        // The open card follows the index.
        let asking = agent(2, SessionStatus::Idle {}, Some((asks(), 5)));
        index(&shell, 2, vec![asking], cx);
        assert!(cx.debug_bounds("agents-need-you").is_some());
        assert!(cx.debug_bounds("status-agents-quiet").is_none());

        // The pointer goes into the card, which stays, and clicks the row.
        let row: &'static str = format!("status-agent-{}", id(2)).leak();
        rest_on(row, cx);
        let at = cx.debug_bounds(row).expect("the card went").center();
        cx.simulate_click(at, Modifiers::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("status-card").is_none());
        let asked = shell.read_with(cx, |s, _| s.selected());
        assert_eq!(asked, Some(Selection::Agent(id(2))));
    }

    #[gpui::test]
    fn many_agents_scroll_in_a_card_of_limited_height(cx: &mut TestAppContext) {
        use crate::sidebar::model::tests::{project, worktree};
        use crate::status_bar::agents::tests::{agent, asks};
        use chasm_protocol::SessionStatus;

        let (shell, cx) = shell_with(cx, Vec::new());
        cx.simulate_resize(size(px(1200.), px(1000.)));
        let mut rows = vec![
            project("p", "acme", "/acme"),
            worktree("p", "/acme", Some("main"), true),
            agent(41, SessionStatus::Idle {}, None),
        ];
        rows.extend((1..=40).map(|n| {
            let cause = Some((asks(), i64::from(n)));
            agent(n, SessionStatus::Idle {}, cause)
        }));
        index(&shell, 1, rows, cx);
        rest_on("status-part-agents", cx);
        let card = cx.debug_bounds("status-card").unwrap();
        assert!(card.size.height < px(500.), "{card:?}");
        // The count of the idle ones stays in sight.
        let idle = cx.debug_bounds("status-agents-idle").unwrap();
        assert!(idle.bottom() <= card.bottom());
    }

    #[gpui::test]
    fn an_index_change_the_agents_item_does_not_show_draws_nothing(cx: &mut TestAppContext) {
        use crate::sidebar::model::tests::{project, worktree};
        use crate::status_bar::agents::tests::{agent, asks, done};
        use chasm_protocol::SessionStatus;

        let (shell, cx) = shell_with(cx, Vec::new());
        let rows = vec![
            project("p", "acme", "/acme"),
            worktree("p", "/acme", Some("main"), true),
            agent(1, SessionStatus::Idle {}, None),
        ];
        index(&shell, 1, rows, cx);
        let drawn = Rc::new(Cell::new(0));
        let bar = shell.read_with(cx, |s, _| s.status_bar.clone());
        let count = drawn.clone();
        let _watch = cx.update(|_, cx| cx.observe(&bar, move |_, _| count.set(count.get() + 1)));
        let before = BAR.with(Cell::get);
        index(
            &shell,
            2,
            vec![agent(1, SessionStatus::Working {}, None)],
            cx,
        );
        let finished = agent(1, SessionStatus::Idle {}, Some((done(), 5)));
        index(&shell, 3, vec![finished], cx);
        assert_eq!((drawn.get(), BAR.with(Cell::get)), (0, before));
        let asking = agent(1, SessionStatus::Idle {}, Some((asks(), 6)));
        index(&shell, 4, vec![asking], cx);
        assert!(drawn.get() > 0);
    }

    #[gpui::test]
    fn an_item_shows_while_it_has_something_to_say_and_is_listed(cx: &mut TestAppContext) {
        let (shell, cx) = shell_with(cx, vec![item("quiet.sh", r#"{"bar": []}"#)]);
        assert!(cx.debug_bounds("status-item-quiet.sh").is_none());
        change(&shell, 1, item("quiet.sh", r#"{"bar": ["9 GB"]}"#), cx);
        assert!(cx.debug_bounds("status-item-quiet.sh").is_some());
        arrange(&shell, BarLayout::default(), cx);
        assert!(cx.debug_bounds("status-item-quiet.sh").is_none());
    }

    #[gpui::test]
    fn what_is_in_the_bar_stands_as_the_config_lists_it(cx: &mut TestAppContext) {
        let rows = ["a.sh", "b.sh", "c.sh"].map(|file| item(file, r#"{"bar": ["item"]}"#));
        let (shell, cx) = shell_with(cx, rows.into());
        let order = |cx: &mut VisualTestContext| {
            let mut found: Vec<_> = [
                "status-part-connection",
                "status-part-agents",
                "status-item-a.sh",
                "status-item-b.sh",
                "status-item-c.sh",
            ]
            .into_iter()
            .filter_map(|name| Some((cx.debug_bounds(name)?, name)))
            .collect();
            found.sort_by(|a, b| a.0.left().partial_cmp(&b.0.left()).unwrap());
            found
        };
        let names = |found: &[(gpui::Bounds<gpui::Pixels>, &'static str)]| {
            found.iter().map(|(_, name)| *name).collect::<Vec<_>>()
        };
        arrange(&shell, layout("c.sh agents a.sh", "b.sh connection"), cx);
        let found = order(cx);
        assert_eq!(
            names(&found),
            [
                "status-item-c.sh",
                "status-part-agents",
                "status-item-a.sh",
                "status-item-b.sh",
                "status-part-connection"
            ]
        );
        // As far from the window's one side as from the other.
        let width = cx.update(|window, _| window.viewport_size().width);
        let ends = (found[0].0.left(), width - found[4].0.right());
        assert!((ends.0 - ends.1).abs() <= px(1.), "{ends:?}");
        assert!(found[2].0.right() + px(100.) < found[3].0.left());

        // A lost connection shows though the config doesn't list it.
        arrange(&shell, layout("a.sh", ""), cx);
        assert_eq!(names(&order(cx)), ["status-item-a.sh"]);
        let hub = shell.read_with(cx, |s, _| s.hub.clone());
        hub.update(cx, |hub, cx| {
            let gone = Event::State(chasm_client::ConnState::Disconnected);
            hub.apply_events(vec![gone], cx)
        });
        cx.run_until_parked();
        assert_eq!(
            names(&order(cx)),
            ["status-part-connection", "status-item-a.sh"]
        );
    }

    #[gpui::test]
    fn an_item_that_prints_the_same_again_draws_nothing(cx: &mut TestAppContext) {
        let row = |line: &str, printed_ms: i64| StatusItemRow {
            printed_ms: Some(printed_ms),
            ..item("a.sh", line)
        };
        let (one, two) = (r#"{"bar": ["1"]}"#, r#"{"bar": ["2"]}"#);
        let (shell, cx) = shell_with(cx, vec![row(one, 1)]);
        let drawn = Rc::new(Cell::new(0));
        let bar = shell.read_with(cx, |s, _| s.status_bar.clone());
        let count = drawn.clone();
        let _watch = cx.update(|_, cx| cx.observe(&bar, move |_, _| count.set(count.get() + 1)));
        change(&shell, 1, row(one, 2), cx);
        change(&shell, 2, row(one, 3), cx);
        assert_eq!(drawn.get(), 0, "the same line had the bar drawn");
        change(&shell, 3, row(two, 4), cx);
        assert!(drawn.get() > 0, "a new line didn't");

        // One that is turned off goes at once.
        drawn.set(0);
        let off = StatusItemRow {
            state: StatusItemState::Off {},
            ..row(two, 4)
        };
        change(&shell, 4, off, cx);
        assert!(drawn.get() > 0);
        assert!(cx.debug_bounds("status-item-a.sh").is_none());
    }

    #[gpui::test]
    fn a_changing_item_leaves_the_bar_and_its_neighbours_alone(cx: &mut TestAppContext) {
        let rows = vec![
            item("a.sh", r#"{"bar": [{"dot": "green"}, "a"]}"#),
            item("load.py", r#"{"bar": ["1%"]}"#),
            item("z.sh", r#"{"bar": ["z"]}"#),
        ];
        let (shell, cx) = shell_with(cx, rows);
        // The first frame drawn from the caches.
        shell.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        let drawn = |cx: &mut VisualTestContext| {
            shell.read_with(cx, |s, cx| {
                let bar = s.status_bar.read(cx);
                let [a, load, z] = ["a.sh", "load.py", "z.sh"].map(|f| bar.renders(f));
                (BAR.with(Cell::get), a, z, load)
            })
        };
        let before = drawn(cx);
        shell.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(drawn(cx), before, "the shell's own frame drew items");

        // One as wide leaves its neighbours where they are.
        for (seq, n) in [(1, 2), (2, 3), (3, 4)] {
            let line = format!(r#"{{"bar": [{{"text": "{n}%", "width": 40}}]}}"#);
            change(&shell, seq, item("load.py", &line), cx);
        }
        let after = drawn(cx);
        assert!(after.3 > before.3, "it wasn't drawn");
        assert_eq!(after.0, before.0, "the bar drew for an item");
        assert_eq!(after.1, before.1, "the item before it drew");
        // The last moved once, as the item before it took its width.
        assert!(after.2 <= before.2 + 1, "the item after it drew each time");
    }

    #[gpui::test]
    fn what_does_not_fit_folds_into_a_card(cx: &mut TestAppContext) {
        let rows = (0..15)
            .map(|i| item(&format!("item{i:02}.sh"), r#"{"bar": ["buildbox 81%"]}"#))
            .collect();
        let (_shell, cx) = shell_with(cx, rows);
        cx.simulate_resize(size(px(900.), px(600.)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("status-item-item00.sh").is_some());
        assert!(cx.debug_bounds("status-item-item14.sh").is_none());
        let more = cx.debug_bounds("status-more").unwrap();
        assert!(more.right() <= px(900.));
        cx.simulate_click(more.center(), Modifiers::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("status-folded-item14.sh").is_some());
        assert!(cx.debug_bounds("status-folded-item00.sh").is_none());
        cx.simulate_resize(size(px(3000.), px(600.)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("status-item-item14.sh").is_some());
        assert!(cx.debug_bounds("status-more").is_none());
        assert!(cx.debug_bounds("status-card").is_none());
    }

    #[gpui::test]
    fn a_card_opens_on_rest_lets_the_pointer_in_and_closes_on_escape(cx: &mut TestAppContext) {
        let rows = vec![
            item(
                "buildbox.py",
                r#"{"bar": ["buildbox"], "card": ["Up since 09:10"]}"#,
            ),
            item("plain.sh", r#"{"bar": ["plain"]}"#),
        ];
        let (_shell, cx) = shell_with(cx, rows);
        rest_on("status-item-plain.sh", cx);
        assert!(cx.debug_bounds("status-card").is_none(), "it has no card");
        rest_on("status-item-buildbox.py", cx);
        let card = cx.debug_bounds("status-card").expect("no card");
        let bar = cx.debug_bounds("status-item-buildbox.py").unwrap();
        assert!(card.bottom() <= bar.top());
        rest_on("status-card", cx);
        assert!(
            cx.debug_bounds("status-card").is_some(),
            "it went under the pointer"
        );
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(cx.debug_bounds("status-card").is_none());

        rest_on("status-item-buildbox.py", cx);
        assert!(cx.debug_bounds("status-card").is_some());
        cx.simulate_mouse_move(point(px(5.), px(5.)), None, Modifiers::default());
        cx.executor().advance_clock(Duration::from_millis(300));
        cx.run_until_parked();
        assert!(cx.debug_bounds("status-card").is_none());
    }

    #[gpui::test]
    fn the_card_follows_the_pointer_to_the_next_item(cx: &mut TestAppContext) {
        let line = |card: &str| format!(r#"{{"bar": ["item"], "card": ["{card}"]}}"#);
        let rows = vec![
            item("a.py", &line("a")),
            item("b.py", &line("a much longer card than that of the other")),
        ];
        let (_shell, cx) = shell_with(cx, rows);
        for (from, to) in [("a.py", "b.py"), ("b.py", "a.py")] {
            let at = |file: &str| match file {
                "a.py" => "status-item-a.py",
                _ => "status-item-b.py",
            };
            rest_on(at(from), cx);
            let first = cx.debug_bounds("status-card").expect("no card");
            rest_on(at(to), cx);
            let next = cx.debug_bounds("status-card").expect("no next card");
            assert_ne!(first, next);
        }
    }

    #[gpui::test]
    fn a_card_stays_until_the_next_one_takes_its_place(cx: &mut TestAppContext) {
        let rows = ["a.py", "b.py", "c.py"]
            .map(|file| item(file, r#"{"bar": ["item"], "card": ["more"]}"#));
        let (_shell, cx) = shell_with(cx, rows.into());
        let [a, b, c] = ["status-item-a.py", "status-item-b.py", "status-item-c.py"]
            .map(|name| cx.debug_bounds(name).unwrap());
        let between = |l: gpui::Bounds<gpui::Pixels>, r: gpui::Bounds<gpui::Pixels>| {
            point((l.right() + r.left()) / 2., l.center().y)
        };
        // Whether a card shows all through the next `ms`.
        let shows = |ms: u64, cx: &mut VisualTestContext| {
            (0..ms / 10).all(|_| {
                cx.executor().advance_clock(Duration::from_millis(10));
                cx.run_until_parked();
                cx.debug_bounds("status-card").is_some()
            })
        };
        let go = |to, cx: &mut VisualTestContext| {
            cx.simulate_mouse_move(to, None, Modifiers::default());
        };
        rest_on("status-item-a.py", cx);
        let first = cx.debug_bounds("status-card").expect("no card");
        go(between(a, b), cx);
        assert!(shows(150, cx));
        go(b.center(), cx);
        assert!(shows(400, cx), "it went before the next one came");
        assert_ne!(cx.debug_bounds("status-card"), Some(first));

        // Also past one the pointer leaves before its card opens.
        go(between(b, c), cx);
        assert!(shows(150, cx));
        go(c.center(), cx);
        assert!(shows(150, cx));
        go(between(b, c), cx);
        assert!(shows(100, cx));
        go(b.center(), cx);
        assert!(shows(400, cx), "it went as the pointer turned back");

        // One left for good goes, though the pointer came by another.
        go(between(b, c), cx);
        assert!(shows(150, cx));
        go(c.center(), cx);
        assert!(shows(150, cx));
        go(point(px(5.), px(5.)), cx);
        cx.executor().advance_clock(Duration::from_millis(250));
        cx.run_until_parked();
        assert!(cx.debug_bounds("status-card").is_none(), "it stayed");
    }

    #[gpui::test]
    fn a_card_stays_as_its_item_slides_from_under_a_still_pointer(cx: &mut TestAppContext) {
        let wide = |n: u32| format!(r#"{{"bar": [{{"text": "x", "width": {n}}}]}}"#);
        let rows = vec![
            item("load.py", &wide(20)),
            item(
                "queue.py",
                r#"{"bar": ["4"], "card": ["Oldest job 12 min"]}"#,
            ),
        ];
        let (shell, cx) = shell_with(cx, rows);
        rest_on("status-item-queue.py", cx);
        let card = cx.debug_bounds("status-card").expect("no card");
        let item_at = cx.debug_bounds("status-item-queue.py").unwrap();
        for (seq, n) in [(1, 120), (2, 130), (3, 20), (4, 120)] {
            change(&shell, seq, item("load.py", &wide(n)), cx);
            cx.executor().advance_clock(Duration::from_millis(400));
            cx.run_until_parked();
            let now = cx.debug_bounds("status-card").expect("the card went");
            assert_eq!(now, card, "the card slid");
        }
        assert!(cx.debug_bounds("status-item-queue.py").unwrap().left() > item_at.right());
        cx.simulate_mouse_move(point(px(5.), px(5.)), None, Modifiers::default());
        cx.executor().advance_clock(Duration::from_millis(400));
        cx.run_until_parked();
        assert!(cx.debug_bounds("status-card").is_none(), "it stayed");
    }

    #[gpui::test]
    fn a_lasting_failure_shows_and_offers_to_ask_an_agent(cx: &mut TestAppContext) {
        let (shell, cx) = shell_with(cx, vec![broken("buildbox.py")]);
        assert!(cx.debug_bounds("status-item-buildbox.py").is_none());
        cx.executor().advance_clock(Duration::from_millis(2100));
        cx.run_until_parked();
        rest_on("status-item-buildbox.py", cx);
        assert!(cx.debug_bounds("status-ask").is_some());
        change(&shell, 1, item("buildbox.py", r#"{"bar": ["81%"]}"#), cx);
        assert!(
            cx.debug_bounds("status-card").is_none(),
            "nothing is wrong now"
        );
        assert!(cx.debug_bounds("status-item-buildbox.py").is_some());
    }

    #[gpui::test]
    fn a_refused_click_says_why(cx: &mut TestAppContext) {
        let (shell, cx) = shell_with(cx, vec![item("buildbox.py", r#"{"bar": ["x"]}"#)]);
        shell.update(cx, |shell, cx| {
            let act = StatusItemAct::Click { id: "wake".into() };
            shell.act_on_status_item("buildbox.py", act, cx);
        });
        refuse(&shell, "it isn't running", cx);
        shell.update(cx, |shell, _| {
            let said = shell.notice.clone().map(Notice::into_text);
            assert_eq!(
                said.as_deref(),
                Some("buildbox didn't get the click: it isn't running")
            );
        });
    }

    #[gpui::test]
    fn a_right_click_turns_off_what_it_is_on(cx: &mut TestAppContext) {
        let (shell, cx) = shell_with(cx, vec![item("buildbox.py", r#"{"bar": ["x"]}"#)]);
        for (on, expected) in [
            (
                "status-item-buildbox.py",
                &[
                    "Open program",
                    "Restart",
                    "Turn off",
                    "",
                    "Status bar settings",
                ][..],
            ),
            (
                "status-part-connection",
                &["Turn off", "", "Status bar settings"],
            ),
        ] {
            let at = cx.debug_bounds(on).unwrap().center();
            cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
            cx.run_until_parked();
            shell.update(cx, |shell, cx| {
                let menu = shell.menu.take().expect("no menu");
                let items = shell.menu_items(&menu, cx).unwrap();
                let labels: Vec<_> = items.iter().map(|i| i.label.to_string()).collect();
                assert_eq!(labels, expected);
            });
        }
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                let entry = BarEntry::Part(chasm_config::BarPart::Connection);
                shell.status_bar_picked(entry, StatusPick::TurnOff, window, cx);
            })
        });
        refuse(&shell, "no room", cx);
        shell.update(cx, |shell, _| {
            let said = shell.notice.clone().map(Notice::into_text);
            assert!(said.unwrap().starts_with("Couldn't turn off Connection: "));
        });
    }

    #[test]
    fn a_prompt_quotes_the_error_and_the_end_of_stderr() {
        let mut failure = Failure {
            file: "buildbox.py".into(),
            path: "/Users/me/.config/chasm/statusbar/buildbox.py".into(),
            error: "exited with 1: KeyError: 'cpu'".into(),
            stderr: Some(format!("{}KeyError: 'cpu'\n", "x".repeat(5000))),
        };
        let prompt = fix_prompt(&failure);
        assert!(prompt.contains(&failure.path) && prompt.contains(&failure.error));
        assert!(prompt.contains("xKeyError: 'cpu'\n````"));
        assert!(prompt.contains("`chasm skill statusbar`"));
        assert!(prompt.chars().count() < 2500);
        failure.stderr = None;
        assert!(!fix_prompt(&failure).contains("stderr"));
    }
}
