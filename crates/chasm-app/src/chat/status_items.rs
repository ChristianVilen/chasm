//! The card where an agent made one of the user's status bar items: the
//! item as it looks now, and Remove.
//!
//! An agent that made an item puts it in the bar with `chasm statusbar on
//! NAME`, which checks it, as `chasm statusbar check NAME` does by itself.
//! The last check of an item in a turn that drew it shows as the card.
//!
//! A card reads the items the app follows for its status bar and never
//! asks for them itself, so no program runs because a chat shows.

use std::collections::{HashMap, HashSet};

use chasm_client::{TimelineView, View};
use chasm_model::status_bar::words;
use chasm_model::{ItemBody, ItemId, ToolKind, ToolOutcome, TurnId};
use chasm_protocol::{ActResult, Action, StatusItemAct, StatusItemRow, StatusItemState, Topic};
use gpui::{
    AnyElement, App, Context, Entity, EntityId, FontWeight, IntoElement, RenderOnce, SharedString,
    Subscription, WeakEntity, Window, div, prelude::*,
};

use super::ChatView;
use crate::dev_control::maybe_target;
use crate::settings::status_bar::{Cut, OnTheBar, SETTLE};
use crate::status_bar::pieces::{PictureView, Place};
use crate::style;
use crate::style::Typed as _;
use crate::sync::SyncHub;

/// The file of the status bar item a finished call checked and found
/// drawn, as its output says, when that is the last the call did and
/// nothing before it printed anything.
pub(super) fn item_checked(body: &ItemBody) -> Option<&str> {
    let ItemBody::ToolCall {
        tool: ToolKind::Bash,
        input,
        result: Some(result),
        ..
    } = body
    else {
        return None;
    };
    let mut said = (result.preview.lines()).map(|line| line.strip_prefix("status bar item "));
    let (file, _) = said.next()??.split_once(": drawn")?;
    // Of several checks, a card would show one alone.
    if file.is_empty() || result.outcome != ToolOutcome::Success || said.flatten().next().is_some()
    {
        return None;
    }
    let command = input.get("command").and_then(|c| c.as_str())?;
    ends_in_check(command).then_some(file)
}

/// Whether the last command of `command`, a line or a script, is a
/// `chasm statusbar on` or `chasm statusbar check`.
fn ends_in_check(command: &str) -> bool {
    let line = command.trim().lines().next_back().unwrap_or_default();
    let last = line.trim().trim_end_matches(';');
    let last = last.rsplit("&&").next().unwrap_or_default();
    let last = last.rsplit(';').next().unwrap_or_default().trim();
    let last = last.strip_suffix("2>&1").unwrap_or(last);
    let mut words = last.split_whitespace();
    let chasm = words.next().map(|program| program.rsplit('/').next());
    chasm == Some(Some("chasm"))
        && words.next() == Some("statusbar")
        && matches!(words.next(), Some("on" | "check"))
        && !last.contains(['&', '|', '<', '>', '`', '$', '('])
}

/// The calls of `view` that show as cards: of each turn's checks of an
/// item, the last.
pub(super) fn cards(view: &TimelineView) -> HashSet<&ItemId> {
    let mut last: HashMap<(Option<TurnId>, &str), &ItemId> = HashMap::new();
    for row in view.rows.values() {
        if let Some(file) = item_checked(&row.item.body) {
            last.insert((row.item.turn, file), &row.item.id);
        }
    }
    last.into_values().collect()
}

/// How removing an item from its card went.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Removal {
    Asked,
    /// chasmd did it just now; the items may still list it for a moment.
    Done,
    /// Done a while ago: an item of that name is another.
    Over,
    Refused(String),
}

/// What is known of a card's item.
#[derive(Clone, Debug, Default, PartialEq)]
enum Listed {
    /// Nothing: the app doesn't follow the items, or chasmd hasn't said.
    #[default]
    Unknown,
    On,
    /// The bar doesn't have it.
    Off,
    Failed(String),
    Gone,
}

impl Listed {
    fn of(row: Option<&StatusItemRow>) -> Self {
        match row.map(|row| &row.state) {
            None => Self::Gone,
            Some(StatusItemState::Off {}) => Self::Off,
            Some(StatusItemState::Failed { error, .. }) => Self::Failed(error.clone()),
            Some(StatusItemState::Running { .. } | StatusItemState::Waiting { .. }) => Self::On,
        }
    }

    /// What the card says of the item, and whether it offers Remove.
    fn words(&self, removal: Option<&Removal>) -> (String, bool) {
        match (self, removal) {
            (Self::Unknown | Self::Gone, Some(Removal::Done | Removal::Over)) => {
                ("Removed. The program is in the Trash.".to_owned(), false)
            }
            (Self::Gone, _) => ("No longer in your status bar".to_owned(), false),
            (_, Some(Removal::Asked | Removal::Done)) => ("Removing…".to_owned(), false),
            (Self::Unknown, _) => ("Added to your status bar".to_owned(), false),
            (_, Some(Removal::Refused(why))) => (format!("Not removed: {why}"), true),
            (Self::On, _) => ("In your status bar".to_owned(), true),
            (Self::Off, _) => ("Not in your status bar".to_owned(), true),
            (Self::Failed(error), _) => (format!("Failed: {error}"), true),
        }
    }
}

/// An item as its card last saw it, kept only while the card is drawn.
struct Seen {
    file: String,
    listed: Listed,
    /// Its picture, and the picture's words.
    picture: Option<(Entity<PictureView>, String)>,
    /// The subscription followed; another takes its place when the app
    /// lets go of the items and follows them again.
    follows: Option<(EntityId, Subscription)>,
    _hub: Subscription,
}

impl Seen {
    fn new(file: String, cx: &mut Context<Self>) -> Self {
        let hub = SyncHub::global(cx);
        let mut this = Self {
            file,
            listed: Listed::Unknown,
            picture: None,
            follows: None,
            _hub: cx.observe(&hub, |this, _, cx| this.look(cx)),
        };
        this.look(cx);
        this
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        let hub = SyncHub::global(cx);
        let cell = hub.read(cx).followed(&Topic::StatusBar {});
        if cell.as_ref().map(Entity::entity_id) != self.follows.as_ref().map(|(id, _)| *id) {
            self.follows = cell.map(|cell| {
                (
                    cell.entity_id(),
                    cx.observe(&cell, |this, _, cx| this.look(cx)),
                )
            });
        }
        let row = match hub.read(cx).followed_view(&Topic::StatusBar {}) {
            Some(View::StatusBar(rows)) => rows.get(&self.file).cloned(),
            // What was seen last stays while nothing newer is known.
            _ => return,
        };
        let listed = Listed::of(row.as_ref());
        let had = self.picture.is_some();
        match row.as_ref().and_then(|row| row.picture.as_ref()) {
            Some(picture) => {
                let faint = matches!(listed, Listed::Failed(_));
                let (view, said) = self.picture.get_or_insert_with(|| {
                    (cx.new(|cx| PictureView::new(Place::Bar, cx)), String::new())
                });
                *said = words(&picture.bar);
                view.update(cx, |view, cx| view.show(&picture.bar, faint, cx));
            }
            None => self.picture = None,
        }
        if self.listed != listed || self.picture.is_some() != had {
            self.listed = listed;
            cx.notify();
        }
    }
}

#[derive(IntoElement)]
struct Card {
    id: SharedString,
    file: String,
    removal: Option<Removal>,
    can_act: bool,
    chat: WeakEntity<ChatView>,
}

impl RenderOnce for Card {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            id, file, removal, ..
        } = self;
        let seen = {
            let file = file.clone();
            window.use_keyed_state(id.clone(), cx, |_, cx| Seen::new(file, cx))
        };
        let seen = seen.read(cx);
        // What was seen before a removal says nothing of the item after it.
        let followed = SyncHub::global(cx)
            .read(cx)
            .followed_view(&Topic::StatusBar {})
            .is_some();
        let removed = matches!(removal, Some(Removal::Done | Removal::Over));
        let (listed, picture) = match removed && !followed {
            true => (&Listed::Unknown, None),
            false => (&seen.listed, seen.picture.clone()),
        };
        let (says, removes) = listed.words(removal.as_ref());
        let bad = matches!(removal, Some(Removal::Refused(_))) && removes
            || matches!(listed, Listed::Failed(_));
        let name = chasm_protocol::item_name(&file).to_owned();
        let remove = (removes && self.can_act).then(|| {
            let (chat, file) = (self.chat.clone(), file.clone());
            let target = file.clone();
            super::heartbeats::button(SharedString::from(format!("{id}-remove")), "Remove")
                .debug_selector(|| "status-item-remove".to_owned())
                .relative()
                .children(maybe_target(|| format!("chat-item-remove-{target}")))
                .on_click(move |_, _, cx| {
                    chat.update(cx, |chat, cx| chat.remove_status_item(file.clone(), cx))
                        .ok();
                })
        });
        // As tall whatever it says, so the transcript never moves for it.
        div()
            .debug_selector(|| "status-item-card".to_owned())
            .w_full()
            .h(style::r(44.))
            .px(style::r(9.))
            .flex()
            .items_center()
            .gap(style::r(10.))
            .rounded(style::radius::R8)
            .border_1()
            .border_color(style::border())
            .bg(style::panel_low())
            .children(picture.map(|(picture, words)| {
                // Room for the rest of the card in a narrow chat.
                div()
                    .flex_none()
                    .max_w(gpui::relative(0.4))
                    .child(OnTheBar::new(format!("{id}-picture"), picture, words))
            }))
            .child(
                div()
                    .flex_shrink(1.)
                    .min_w(style::r(24.))
                    .ty(style::ty::LABEL)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(style::text())
                    .child(Cut::new(format!("{id}-name"), name)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(style::r(40.))
                    .ty(style::ty::LABEL)
                    .text_color(match bad {
                        true => style::fail(),
                        false => style::muted(),
                    })
                    .child(Cut::new(format!("{id}-state"), says)),
            )
            .children(remove)
    }
}

impl ChatView {
    /// The card of the item `file`, for the call `id` that checked it.
    pub(super) fn status_item_card(
        &self,
        id: &ItemId,
        file: &str,
        cx: &Context<Self>,
    ) -> AnyElement {
        Card {
            id: SharedString::from(format!("status-item-{id}")),
            file: file.to_owned(),
            removal: self.status_removals.get(file).cloned(),
            can_act: self.hub.read(cx).state().can_act(),
            chat: cx.entity().downgrade(),
        }
        .into_any_element()
    }

    fn remove_status_item(&mut self, file: String, cx: &mut Context<Self>) {
        self.status_removals.insert(file.clone(), Removal::Asked);
        let action = Action::StatusItem {
            file: file.clone(),
            act: StatusItemAct::Remove {},
        };
        let this = cx.weak_entity();
        self.hub.update(cx, |hub, _| {
            hub.act_then(action, this, move |this, _, result, cx| {
                let removal = match result {
                    ActResult::Done { .. } => {
                        let file = file.clone();
                        cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(SETTLE).await;
                            let _ = this.update(cx, |this, cx| {
                                if let Some(removal) = this.status_removals.get_mut(&file)
                                    && *removal == Removal::Done
                                {
                                    *removal = Removal::Over;
                                    cx.notify();
                                }
                            });
                        })
                        .detach();
                        Removal::Done
                    }
                    ActResult::Rejected { reason } => {
                        Removal::Refused(crate::actions::draft::describe(&reason))
                    }
                };
                this.status_removals.insert(file, removal);
                cx.notify();
            })
        });
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use chasm_client::Event;
    use chasm_model::ToolResult;
    use chasm_model::status_bar::read;
    use chasm_protocol::{Rejection, Row as WireRow, ServerMsg, SubId, TimelineRow, TopicSnapshot};
    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    use super::super::find::tests::frames;
    use super::super::model::{Row, RowKey};
    use super::super::tests::{live, mount, reply, serve_live, serve_timeline};
    use super::*;
    use crate::sync::Lease;

    const CHECK: &str = "chasm statusbar check disk.py";
    const DRAWN: &str = "status bar item disk.py: drawn\n  disk 81%\n";

    fn call(command: &str, out: &str) -> ItemBody {
        ItemBody::ToolCall {
            tool: ToolKind::Bash,
            name: "Bash".into(),
            input: serde_json::json!({ "command": command }),
            result: Some(ToolResult {
                outcome: ToolOutcome::Success,
                preview: out.into(),
                full: None,
                patch: Vec::new(),
                exit_code: None,
            }),
            ended_ms: None,
            live_tail: None,
        }
    }

    #[test]
    fn only_a_check_that_drew_its_item_is_a_card() {
        for command in [
            CHECK,
            "  /usr/local/bin/chasm statusbar check \"disk.py\" 2>&1 ",
            "cd /Users/me/code && chasm statusbar check disk",
            "chmod +x disk.py && chasm statusbar check disk.py",
            "chmod +x disk.py; chasm statusbar check disk.py;",
            "chasm statusbar on disk.py --right",
            "cat > disk.py <<'EOF'\nprint(1)\nEOF\nchmod +x disk.py\nchasm statusbar check disk.py\n",
        ] {
            assert_eq!(item_checked(&call(command, DRAWN)), Some("disk.py"));
        }
        for command in [
            "test -x disk.py || chasm statusbar check disk.py",
            "chasm statusbar check disk.py; ls",
            "chasm statusbar check disk.py | head -1",
            "chasm statusbar check disk.py\nls",
            "chasm statusbar show disk.py",
            "cat out.txt",
        ] {
            assert_eq!(item_checked(&call(command, DRAWN)), None, "{command}");
        }
        let failed = "status bar item disk.py: failed\n";
        assert_eq!(item_checked(&call(CHECK, failed)), None);
        // Something else was printed first, or another item checked too.
        for out in [
            format!("disk.py\n{DRAWN}"),
            format!("{DRAWN}status bar item cpu.py: drawn\n"),
        ] {
            assert_eq!(item_checked(&call(CHECK, &out)), None);
        }
        let mut refused = call(CHECK, DRAWN);
        if let ItemBody::ToolCall {
            result: Some(result),
            ..
        } = &mut refused
        {
            result.outcome = ToolOutcome::Error;
        }
        assert_eq!(item_checked(&refused), None);
    }

    fn checked(pos: u64, turn: TurnId) -> TimelineRow {
        let mut row = reply(pos, "", chasm_model::ItemStatus::Complete);
        row.item.body = call(CHECK, DRAWN);
        row.item.turn = Some(turn);
        row
    }

    /// The first chat with two checks of one item in a finished turn.
    fn shown(cx: &mut TestAppContext) -> (Entity<ChatView>, &mut VisualTestContext) {
        let (host, cx) = mount(cx);
        let chat = host.read_with(cx, |host, _| host.left.clone());
        serve_live(cx, vec![(1, live(1, "")), (2, live(1, ""))], 0);
        serve_timeline(cx, 2, vec![]);
        let turn: TurnId = TurnId {
            run: chasm_model::RunSeq(1),
            n: 1,
        };
        let mut end = reply(3, "Done.", chasm_model::ItemStatus::Complete);
        end.item.turn = Some(turn);
        serve_timeline(cx, 1, vec![checked(1, turn), checked(2, turn), end]);
        frames(cx);
        (chat, cx)
    }

    fn hub(cx: &mut VisualTestContext) -> Entity<SyncHub> {
        cx.update(|_, cx| SyncHub::global(cx))
    }

    /// chasmd's word on which items there are.
    fn publish(cx: &mut VisualTestContext, sub: u32, files: &[&str]) {
        let hub = hub(cx);
        let rows = (files.iter())
            .map(|file| {
                WireRow::StatusItem(Box::new(StatusItemRow {
                    file: (*file).to_owned(),
                    path: format!("/Users/me/.config/chasm/statusbar/{file}"),
                    state: StatusItemState::Running { since_ms: 0 },
                    picture: read(r#"{"bar": ["disk", "81%"]}"#, &|_| Err(String::new()))
                        .ok()
                        .map(|reading| Box::new(reading.picture)),
                    printed_ms: None,
                    warnings: Vec::new(),
                }))
            })
            .collect();
        hub.update(cx, |hub, cx| {
            let handle = hub.handle(&Topic::StatusBar {}).unwrap();
            let sub = SubId(sub);
            let events = vec![
                Event::Resubscribed { handle, sub },
                Event::Topic {
                    handle,
                    msg: ServerMsg::Snapshot {
                        sub,
                        seq: 0,
                        body: TopicSnapshot::StatusBar { rows },
                    },
                },
            ];
            hub.apply_events(events, cx);
        });
        frames(cx);
    }

    fn hold(cx: &mut VisualTestContext) -> Lease {
        let hub = hub(cx);
        let lease = hub.update(cx, |hub, cx| hub.acquire(Topic::StatusBar {}, cx));
        frames(cx);
        lease
    }

    #[gpui::test]
    fn a_finished_turn_keeps_one_card_at_the_last_check(cx: &mut TestAppContext) {
        let (chat, cx) = shown(cx);
        let ids = |rows: &[Row]| {
            (rows.iter())
                .filter_map(|row| match &row.key {
                    RowKey::Item(_, id) => Some(id.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        chat.read_with(cx, |chat, _| {
            let (first, last) = (ItemId::user("i1"), ItemId::user("i2"));
            assert!(ids(&chat.rows).contains(&last));
            assert!(!ids(&chat.rows).contains(&first));
            assert!(chat.model.is_item_card(&last) && !chat.model.is_item_card(&first));
        });
        assert!(cx.debug_bounds("status-item-card").is_some());
    }

    #[gpui::test]
    fn a_card_never_asks_for_the_items_itself(cx: &mut TestAppContext) {
        let (_chat, cx) = shown(cx);
        let hub = hub(cx);
        let holders = |cx: &mut VisualTestContext| {
            hub.read_with(cx, |hub, _| hub.holders(&Topic::StatusBar {}))
        };
        assert_eq!(holders(cx), 0);
        assert!(hub.read_with(cx, |hub, _| hub.followed(&Topic::StatusBar {}).is_none()));
        // What it can't know it doesn't offer to remove.
        assert!(cx.debug_bounds("status-item-remove").is_none());
        // It follows them once the app holds them.
        let _bar = hold(cx);
        publish(cx, 900, &["disk.py"]);
        assert_eq!(holders(cx), 1);
        assert!(cx.debug_bounds("status-item-remove").is_some());
        publish(cx, 901, &[]);
        assert!(cx.debug_bounds("status-item-remove").is_none());
    }

    #[gpui::test]
    fn remove_asks_once_and_a_refusal_offers_it_again(cx: &mut TestAppContext) {
        let (chat, cx) = shown(cx);
        let hub = hub(cx);
        let _bar = hold(cx);
        publish(cx, 900, &["disk.py"]);
        let remove = |cx: &mut VisualTestContext| {
            let at = cx.debug_bounds("status-item-remove").unwrap().center();
            cx.simulate_click(at, Modifiers::default());
            frames(cx);
            let (id, action) = hub.read_with(cx, |hub, _| hub.acted().last().unwrap().clone());
            assert_eq!(
                action,
                Action::StatusItem {
                    file: "disk.py".into(),
                    act: StatusItemAct::Remove {},
                }
            );
            assert!(cx.debug_bounds("status-item-remove").is_none());
            id
        };
        let answer = |cx: &mut VisualTestContext, action_id, result| {
            hub.update(cx, |hub, cx| {
                hub.apply_events(vec![Event::Ack { action_id, result }], cx)
            });
            frames(cx);
        };
        let id = remove(cx);
        let reason = Rejection::BadStatusItem {
            reason: "the disk is read-only".into(),
        };
        answer(cx, id, ActResult::Rejected { reason });
        let id = remove(cx);
        publish(cx, 901, &[]);
        let done = ActResult::Done {
            created: None,
            draft_rev: None,
        };
        answer(cx, id, done);
        assert!(cx.debug_bounds("status-item-remove").is_none());
        chat.read_with(cx, |chat, _| {
            assert_eq!(chat.status_removals.get("disk.py"), Some(&Removal::Done));
        });
    }

    /// Settings, which followed the items, was left before Remove.
    #[gpui::test]
    fn a_removed_item_stays_removed_once_nothing_follows_the_items(cx: &mut TestAppContext) {
        let (chat, cx) = shown(cx);
        let hub = hub(cx);
        let settings = hold(cx);
        publish(cx, 900, &["disk.py"]);
        drop(settings);
        frames(cx);
        hub.update(cx, |hub, cx| hub.end_lingering(cx));
        frames(cx);
        assert!(hub.read_with(cx, |hub, _| hub.followed(&Topic::StatusBar {}).is_none()));
        let at = cx.debug_bounds("status-item-remove").unwrap().center();
        cx.simulate_click(at, Modifiers::default());
        let (action_id, _) = hub.read_with(cx, |hub, _| hub.acted().last().unwrap().clone());
        let result = ActResult::Done {
            created: None,
            draft_rev: None,
        };
        hub.update(cx, |hub, cx| {
            hub.apply_events(vec![Event::Ack { action_id, result }], cx)
        });
        cx.executor().advance_clock(SETTLE * 2);
        frames(cx);
        chat.read_with(cx, |chat, _| {
            assert_eq!(chat.status_removals.get("disk.py"), Some(&Removal::Over));
        });
        assert!(cx.debug_bounds("status-item-remove").is_none());
    }

    #[test]
    fn a_card_says_only_what_is_known() {
        let words = |listed: Listed, removal: Option<Removal>| listed.words(removal.as_ref());
        assert_eq!(
            words(Listed::On, None),
            ("In your status bar".to_owned(), true)
        );
        assert_eq!(
            words(Listed::Gone, None),
            ("No longer in your status bar".to_owned(), false)
        );
        assert_eq!(
            words(Listed::Gone, Some(Removal::Done)).0,
            "Removed. The program is in the Trash."
        );
        // Still listed for a moment, and made again since.
        assert_eq!(words(Listed::On, Some(Removal::Done)).0, "Removing…");
        assert_eq!(
            words(Listed::On, Some(Removal::Over)),
            ("In your status bar".to_owned(), true)
        );
    }
}
