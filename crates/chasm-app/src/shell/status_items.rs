//! The user's own status bar items: bringing them up to date with chasmd,
//! and what a click, their menu and a broken one's card ask for.

use chasm_protocol::StatusItemAct;

use super::*;
use crate::sidebar::menu::StatusPick;
use crate::status_bar::items::{Asked, Failure};

/// An action on an item on its way to chasmd, and the item's name.
pub(super) struct StatusActing {
    id: ActionId,
    name: String,
    act: StatusItemAct,
}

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
        let hub = self.hub.clone();
        let hub = hub.read(cx);
        let Some((View::StatusBar(rows), _)) = hub.view(&self.status_topic) else {
            return;
        };
        let connected = hub.state().connected();
        if self.status_items.read(cx).has(rows, connected) {
            return;
        }
        let rows = rows.clone();
        self.status_items
            .update(cx, |items, cx| items.set(&rows, connected, cx));
    }

    pub(super) fn status_item_asked(&mut self, asked: &Asked, cx: &mut Context<Self>) {
        match asked {
            Asked::Act { file, act } => self.act_on_status_item(file, act.clone(), cx),
            Asked::Menu { file, at } => {
                self.open_menu_at(MenuTarget::StatusItem(file.clone()), *at, cx)
            }
            Asked::Fix(failure) => self.ask_to_fix(failure, cx),
        }
    }

    pub(super) fn status_item_picked(
        &mut self,
        file: &str,
        pick: StatusPick,
        cx: &mut Context<Self>,
    ) {
        match pick {
            StatusPick::Open => {
                let row = self.status_items.read(cx).row(file);
                if let Some(path) = row.map(|r| r.path.clone()) {
                    self.edit_file(path.into(), None, None, cx);
                }
            }
            StatusPick::Restart => self.act_on_status_item(file, StatusItemAct::Restart {}, cx),
            StatusPick::TurnOff => {
                self.act_on_status_item(file, StatusItemAct::Switch { on: false }, cx)
            }
        }
    }

    fn act_on_status_item(&mut self, file: &str, act: StatusItemAct, cx: &mut Context<Self>) {
        if !self.hub.read(cx).state().connected() {
            return self.hint("chasmd isn't connected.", cx);
        }
        let row = self.status_items.read(cx).row(file);
        let name = row.map_or(file, |r| r.name()).to_owned();
        let file = file.to_owned();
        let asked = act.clone();
        let id = (self.hub).update(cx, |hub, _| {
            hub.act(Action::StatusItem { file, act: asked })
        });
        self.status_acting.push(StatusActing { id, name, act });
    }

    /// Takes chasmd's answer to an action on an item; whether it was one.
    pub(super) fn status_item_acked(&mut self, acked: &Acked, cx: &mut Context<Self>) -> bool {
        let Some(at) = (self.status_acting.iter()).position(|a| a.id == acked.id) else {
            return false;
        };
        let StatusActing { name, act, .. } = self.status_acting.remove(at);
        match &acked.result {
            ActResult::Rejected { reason } => {
                let what = match act {
                    StatusItemAct::Click { .. } => format!("{name} didn't get the click"),
                    StatusItemAct::Restart {} => format!("Couldn't restart {name}"),
                    StatusItemAct::Switch { on: true } => format!("Couldn't turn on {name}"),
                    StatusItemAct::Switch { on: false } => format!("Couldn't turn off {name}"),
                    StatusItemAct::Remove {} => format!("Couldn't remove {name}"),
                };
                self.notice = Some(Notice::Failed(format!("{what}: {}", describe(reason))));
                cx.notify();
            }
            // It is gone from the bar, and this says from where it returns.
            ActResult::Done { .. } if act == StatusItemAct::Switch { on: false } => {
                self.toast(
                    format!("Turned off {name}. Turn it on again in Settings."),
                    None,
                    cx,
                );
            }
            ActResult::Done { .. } => {}
        }
        true
    }

    /// Opens a chat whose prompt, left for the user to send, asks to repair
    /// a broken item.
    fn ask_to_fix(&mut self, failure: &Failure, cx: &mut Context<Self>) {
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
            && self.status_items.update(cx, |items, cx| items.escape(cx))
        {
            cx.stop_propagation();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use chasm_client::Event;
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

    /// A connected shell whose status bar items are `rows`.
    fn shell_with(
        cx: &mut TestAppContext,
        rows: Vec<StatusItemRow>,
    ) -> (Entity<Shell>, &mut VisualTestContext) {
        let (shell, cx) = mount(cx);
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
        cx.run_until_parked();
        (shell, cx)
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

    fn rest_on(selector: &'static str, cx: &mut VisualTestContext) {
        let at = cx.debug_bounds(selector).expect(selector).center();
        cx.simulate_mouse_move(at, None, Modifiers::default());
        cx.executor().advance_clock(Duration::from_millis(600));
        cx.run_until_parked();
    }

    #[gpui::test]
    fn without_anything_to_show_the_bar_makes_no_room(cx: &mut TestAppContext) {
        let (shell, cx) = shell_with(cx, vec![item("quiet.sh", r#"{"bar": []}"#)]);
        shell.read_with(cx, |s, cx| assert!(!s.status_bar.read(cx).has_items()));
        assert!(cx.debug_bounds("status-item-quiet.sh").is_none());
        change(&shell, 1, item("quiet.sh", r#"{"bar": ["9 GB"]}"#), cx);
        shell.read_with(cx, |s, cx| assert!(s.status_bar.read(cx).has_items()));
        assert!(cx.debug_bounds("status-item-quiet.sh").is_some());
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
                let items = s.status_items.read(cx);
                let [a, load, z] = ["a.sh", "load.py", "z.sh"].map(|f| items.renders(f));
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
            let acked = Acked {
                id: shell.status_acting[0].id,
                result: ActResult::Rejected {
                    reason: Rejection::BadStatusItem {
                        reason: "it isn't running".into(),
                    },
                },
            };
            assert!(shell.status_item_acked(&acked, cx));
            let said = shell.notice.clone().map(Notice::into_text);
            assert_eq!(
                said.as_deref(),
                Some("buildbox didn't get the click: it isn't running")
            );
        });
    }

    #[gpui::test]
    fn a_right_click_offers_three_things(cx: &mut TestAppContext) {
        let (shell, cx) = shell_with(cx, vec![item("buildbox.py", r#"{"bar": ["x"]}"#)]);
        let at = cx.debug_bounds("status-item-buildbox.py").unwrap().center();
        cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
        cx.run_until_parked();
        shell.update(cx, |shell, cx| {
            let menu = shell.menu.as_ref().expect("no menu");
            let items = shell.menu_items(menu, cx).unwrap();
            let labels: Vec<_> = items.iter().map(|i| i.label.to_string()).collect();
            assert_eq!(labels, ["Open program", "Restart", "Turn off"]);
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
