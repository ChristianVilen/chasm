//! The Status bar section's list of the user's own items: one line for
//! each program in the `statusbar` folder, with how its item looks now,
//! how the program is doing, a switch, and a menu.
//!
//! Programs run while something holds [`Topic::StatusBar`], so the page
//! holds it only while the section shows.

use std::collections::HashMap;
use std::time::Duration;

use chasm_client::View;
use chasm_config::Setting;
use chasm_model::status_bar::words;
use chasm_protocol::{
    ActResult, Action, AppConfig, StatusItemAct, StatusItemRow, StatusItemState, Topic,
};
use chasm_ui::menu::{MenuItem, MenuTrigger as _, anchored_menu, menu_panel};
use gpui::{
    App, ClickEvent, Context, Div, Entity, FontWeight, Global, IntoElement, RenderOnce, Rgba,
    SharedString, Subscription, Task, Window, canvas, div, prelude::*,
};

use super::{Away, SettingsEvent, SettingsPage, button, group_heading, lock_reason, stop, toggle};
use crate::dev_control::maybe_target;
use crate::icons::{Icon, icon};
use crate::status_bar::pieces::{PictureView, Place};
use crate::style;
use crate::style::Typed as _;
use crate::sync::{Lease, SyncHub};

/// The list of programs that are switched off.
const OFF: &str = "status_bar.off";

const ABOUT: &str = "Small programs that show anything you like in the status bar: whether a server is up, how full a disk is, how far a long job has come. An agent can write one for you.";

const EXAMPLE: &str = "For example: “Show in the status bar whether buildbox is on, with its CPU.”";

/// What the section keeps while it shows.
#[derive(Default)]
pub(super) struct Items {
    lease: Option<(Lease, Subscription)>,
    /// Every item, once chasmd has said which there are.
    lines: Option<Vec<Line>>,
    /// Each item's picture, and its words.
    pictures: HashMap<String, (Entity<PictureView>, String)>,
    /// The item whose menu is open.
    pub(super) menu: Option<String>,
    /// Why chasmd last refused to restart or remove an item, by its file.
    refused: HashMap<String, String>,
    /// Draws the section again when a time in it reads differently.
    tick: Option<Task<()>>,
}

/// An item, without its picture, which its view draws by itself.
#[derive(Clone, Debug, PartialEq)]
struct Line {
    file: String,
    name: String,
    path: String,
    state: StatusItemState,
    warnings: Vec<String>,
}

impl Line {
    fn of(row: &StatusItemRow) -> Self {
        Self {
            file: row.file.clone(),
            name: row.name().to_owned(),
            path: row.path.clone(),
            state: row.state.clone(),
            warnings: row.warnings.clone(),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Pick {
    Open,
    Restart,
    Remove,
}

/// How an item's program is doing: "Running for 3 h", "Runs again in 40 s".
fn state_words(state: &StatusItemState, now: i64) -> String {
    match state {
        StatusItemState::Running { since_ms } => match (now - since_ms).max(0) / 60_000 {
            0 => "Running".to_owned(),
            m @ 1..60 => format!("Running for {m} min"),
            m @ 60..2880 => format!("Running for {} h", m / 60),
            m => format!("Running for {} days", m / 1440),
        },
        StatusItemState::Waiting { again_ms } => match (again_ms - now + 999).div_euclid(1000) {
            ..=0 => "Runs again now".to_owned(),
            s => format!("Runs again in {s} s"),
        },
        StatusItemState::Failed { error, .. } => format!("Failed: {error}"),
        StatusItemState::Off {} => "Off".to_owned(),
    }
}

/// How long until what [`state_words`] says of `states` changes by itself.
fn changes_in(states: impl Iterator<Item = StatusItemState>, now: i64) -> Option<Duration> {
    states
        .filter_map(|state| match state {
            StatusItemState::Running { since_ms } => {
                Some(60_000 - (now - since_ms).rem_euclid(60_000))
            }
            StatusItemState::Waiting { again_ms } if again_ms > now => {
                Some((again_ms - now - 1).rem_euclid(1000) + 1)
            }
            _ => None,
        })
        .min()
        .map(|ms| Duration::from_millis(ms.unsigned_abs()))
}

/// The switches the user has flipped and chasmd hasn't followed yet, by
/// file. One change of an item is on its way at a time, as chasmd may
/// finish two in either order, and the last click is sent once it is
/// answered. Kept apart from the page, which may close before that.
#[derive(Default)]
struct Switches {
    changing: HashMap<String, Change>,
    refused: HashMap<String, String>,
}

struct Change {
    /// What the last click asked for.
    want: bool,
    /// What chasmd was asked for last.
    sent: bool,
    /// chasmd did what it was asked; the item's state will say so.
    done: bool,
}

struct GlobalSwitches(Entity<Switches>);

impl Global for GlobalSwitches {}

/// How long after chasmd did what it was asked the items may still say
/// otherwise.
pub(crate) const SETTLE: Duration = Duration::from_secs(3);

impl Switches {
    fn global(cx: &mut App) -> Entity<Self> {
        if let Some(global) = cx.try_global::<GlobalSwitches>() {
            return global.0.clone();
        }
        let switches = cx.new(|_| Self::default());
        cx.set_global(GlobalSwitches(switches.clone()));
        switches
    }

    fn read(cx: &App) -> Option<&Self> {
        (cx.try_global::<GlobalSwitches>()).map(|global| global.0.read(cx))
    }

    fn flip(&mut self, file: String, on: bool, cx: &mut Context<Self>) {
        self.refused.remove(&file);
        match self.changing.get_mut(&file) {
            Some(change) if !change.done => change.want = on,
            _ => self.send(file, on, cx),
        }
        cx.notify();
    }

    fn send(&mut self, file: String, on: bool, cx: &mut Context<Self>) {
        let change = Change {
            want: on,
            sent: on,
            done: false,
        };
        self.changing.insert(file.clone(), change);
        let action = Action::StatusItem {
            file: file.clone(),
            act: StatusItemAct::Switch { on },
        };
        let this = cx.weak_entity();
        SyncHub::global(cx).update(cx, |hub, _| {
            hub.act_then(action, this, move |this, _, result, cx| {
                this.answered(file, result, cx)
            })
        });
    }

    fn answered(&mut self, file: String, result: ActResult, cx: &mut Context<Self>) {
        let Some(change) = self.changing.get_mut(&file) else {
            return;
        };
        if change.want != change.sent {
            let want = change.want;
            return self.send(file, want, cx);
        }
        match result {
            ActResult::Rejected { reason } => {
                self.changing.remove(&file);
                let why = crate::actions::draft::describe(&reason);
                self.refused.insert(file, why);
            }
            ActResult::Done { .. } => {
                change.done = true;
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(SETTLE).await;
                    let _ = this.update(cx, |this, cx| {
                        if this.changing.get(&file).is_some_and(|c| c.done) {
                            this.changing.remove(&file);
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        }
        cx.notify();
    }

    /// Lets go of the switches chasmd has followed, now that the items
    /// are as `lines` says.
    fn settle(&mut self, lines: &[Line]) {
        self.changing.retain(|file, change| {
            let on = (lines.iter().find(|l| l.file == *file))
                .map(|l| !matches!(l.state, StatusItemState::Off {}));
            !(change.done && on.is_none_or(|on| on == change.want))
        });
        (self.refused).retain(|file, _| lines.iter().any(|l| l.file == *file));
    }
}

/// One line of text, cut with an ellipsis where it doesn't fit; what was
/// cut, or `more`, then shows in a tooltip.
#[derive(IntoElement)]
pub(crate) struct Cut {
    id: SharedString,
    text: SharedString,
    more: Option<SharedString>,
}

impl Cut {
    pub(crate) fn new(id: impl Into<SharedString>, text: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            // Shaped as one line, which a line break can't be.
            text: text.into().replace(['\n', '\r'], " ").into(),
            more: None,
        }
    }

    /// Shows `more` in the tooltip whether or not the text fits.
    pub(crate) fn more(mut self, more: Option<impl Into<SharedString>>) -> Self {
        self.more = more.map(Into::into);
        self
    }
}

impl RenderOnce for Cut {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let cut = window.use_keyed_state(self.id.clone(), cx, |_, _| false);
        let tip = (self.more).or_else(|| cut.read(cx).then(|| self.text.clone()));
        let text = self.text.clone();
        div()
            .id(self.id)
            .relative()
            .min_w_0()
            .max_w_full()
            .truncate()
            .child(self.text)
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let style = window.text_style();
                        let size = style.font_size.to_pixels(window.rem_size());
                        let run = style.to_run(text.len());
                        let line = (window.text_system()).shape_line(text, size, &[run], None);
                        // Layout rounds a line's width to whole pixels.
                        let over = line.width > bounds.size.width + gpui::px(1.);
                        if *cut.read(cx) != over {
                            cut.update(cx, |cut, cx| {
                                *cut = over;
                                cx.notify();
                            });
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full()
                .top_0()
                .left_0(),
            )
            .when_some(tip, |d, tip| {
                d.tooltip(move |_, cx| crate::tooltip::text(tip.clone(), cx))
            })
    }
}

/// An item's picture on a piece of the status bar. One wider than the room
/// ends in an ellipsis, and its words show in a tooltip.
#[derive(IntoElement)]
pub(crate) struct OnTheBar {
    id: SharedString,
    picture: Entity<PictureView>,
    words: SharedString,
}

impl OnTheBar {
    pub(crate) fn new(
        id: impl Into<SharedString>,
        picture: Entity<PictureView>,
        words: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            picture,
            words: words.into(),
        }
    }
}

/// The room beside a picture on its piece of the bar.
const BESIDE: f32 = 8.;

impl RenderOnce for OnTheBar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let cut = window.use_keyed_state(self.id.clone(), cx, |_, _| false);
        let is_cut = *cut.read(cx);
        let words = self.words;
        let measure = canvas(
            move |bounds, window, cx| {
                // The mask is the piece's, inside its edge.
                let room = window.content_mask().bounds.right()
                    - style::r(BESIDE).to_pixels(window.rem_size());
                let over = bounds.right() > room + gpui::px(1.);
                if *cut.read(cx) != over {
                    cut.update(cx, |cut, cx| {
                        *cut = over;
                        cx.notify();
                    });
                }
            },
            |_, _, _, _| {},
        );
        div()
            .id(self.id)
            .relative()
            .min_w_0()
            .max_w_full()
            .h(style::height::H26)
            .px(style::r(BESIDE))
            .flex()
            .items_center()
            .overflow_hidden()
            .rounded(style::radius::R6)
            .border_1()
            .border_color(style::border())
            .bg(style::panel())
            .child(
                div()
                    .relative()
                    .flex_none()
                    .child(self.picture)
                    .child(measure.absolute().size_full().top_0().left_0()),
            )
            .when(is_cut, |d| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .h_full()
                        .px(style::r(5.))
                        .flex()
                        .items_center()
                        .bg(style::panel())
                        .ty(style::ty::CAPTION)
                        .text_color(style::muted())
                        .child("…"),
                )
                .when(!words.is_empty(), |d| {
                    d.tooltip(move |_, cx| crate::tooltip::text(words.clone(), cx))
                })
            })
    }
}

impl SettingsPage {
    /// Starts following the items as the section comes to show, and stops
    /// as it goes.
    pub(super) fn show_items(&mut self, shown: bool, cx: &mut Context<Self>) {
        if !shown {
            self.items = Items::default();
            return;
        }
        if self.items.lease.is_some() {
            return;
        }
        let lease = (self.hub).update(cx, |hub, cx| hub.acquire(Topic::StatusBar {}, cx));
        let follow = cx.observe(lease.cell(), |this, _, cx| this.read_items(cx));
        self.items.lease = Some((lease, follow));
        let switches = Switches::global(cx);
        if self.follows_switches.is_none() {
            self.follows_switches = Some(cx.observe(&switches, |_, _, cx| cx.notify()));
        }
        self.read_items(cx);
    }

    /// Takes the items as chasmd has them now. An item that only looks
    /// different is drawn again by its own view.
    fn read_items(&mut self, cx: &mut Context<Self>) {
        let hub = self.hub.clone();
        let rows: Option<Vec<StatusItemRow>> = {
            let hub = hub.read(cx);
            let view = (self.items.lease.as_ref()).and_then(|(lease, _)| hub.view(lease));
            match view {
                Some((View::StatusBar(rows), _)) => Some(rows.values().cloned().collect()),
                _ => None,
            }
        };
        // Away, chasmd's last word stays.
        let Some(rows) = rows else { return };
        for row in &rows {
            match &row.picture {
                Some(picture) => {
                    let faint = matches!(row.state, StatusItemState::Failed { .. });
                    let (view, said) = (self.items.pictures.entry(row.file.clone()))
                        .or_insert_with(|| {
                            (cx.new(|cx| PictureView::new(Place::Bar, cx)), String::new())
                        });
                    *said = words(&picture.bar);
                    view.update(cx, |view, cx| view.show(&picture.bar, faint, cx));
                }
                None => {
                    self.items.pictures.remove(&row.file);
                }
            }
        }
        let has = |file: &str| rows.iter().any(|row| row.file == file);
        self.items.pictures.retain(|file, _| has(file));
        self.items.refused.retain(|file, _| has(file));
        self.items.menu.take_if(|file| !has(file));
        let lines: Vec<Line> = rows.iter().map(Line::of).collect();
        Switches::global(cx).update(cx, |switches, _| switches.settle(&lines));
        if self.items.lines.as_ref() != Some(&lines) {
            self.items.lines = Some(lines);
            self.tick_items(cx);
            cx.notify();
        }
    }

    /// Draws the section again when the first time in it changes.
    fn tick_items(&mut self, cx: &mut Context<Self>) {
        let states = (self.items.lines.iter().flatten()).map(|line| line.state.clone());
        let next = changes_in(states, crate::sidebar::now_ms());
        self.items.tick = next.map(|next| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(next).await;
                let _ = this.update(cx, |this, cx| {
                    this.tick_items(cx);
                    cx.notify();
                });
            })
        });
    }

    fn pick_for_item(&mut self, line: &Line, pick: Pick, cx: &mut Context<Self>) {
        self.items.menu = None;
        self.items.refused.remove(&line.file);
        cx.notify();
        let act = match pick {
            Pick::Open => return cx.emit(SettingsEvent::OpenProgram(line.path.clone())),
            Pick::Restart => StatusItemAct::Restart {},
            Pick::Remove => StatusItemAct::Remove {},
        };
        let file = line.file.clone();
        let action = Action::StatusItem {
            file: file.clone(),
            act,
        };
        let this = cx.weak_entity();
        self.hub.update(cx, |hub, _| {
            hub.act_then(action, this, move |this, _, result, cx| {
                match (result, pick) {
                    (ActResult::Rejected { reason }, _) => {
                        let why = crate::actions::draft::describe(&reason);
                        let what = match pick {
                            Pick::Remove => "Not removed",
                            _ => "Not restarted",
                        };
                        this.items.refused.insert(file, format!("{what}: {why}"));
                    }
                    (ActResult::Done { .. }, Pick::Remove) => {
                        cx.emit(SettingsEvent::ProgramRemoved(file))
                    }
                    (ActResult::Done { .. }, _) => {}
                }
                cx.notify();
            })
        });
    }

    /// The user's own items, or without any, what they are and how to get
    /// one.
    pub(super) fn status_items(
        &self,
        config: &AppConfig,
        away: Option<Away>,
        cx: &Context<Self>,
    ) -> Div {
        let setting = config.settings.iter().find(|s| s.key == OFF);
        let body = div().flex().flex_col();
        let body = match self.items.lines.as_deref() {
            // Nothing is said of the items until chasmd has.
            None => body,
            Some([]) => body.child(
                div()
                    .max_w(style::r(460.))
                    .pt(style::r(6.))
                    .flex()
                    .flex_col()
                    .gap(style::r(6.))
                    .ty(style::ty::LABEL)
                    .text_color(style::muted())
                    .child(ABOUT)
                    .child(EXAMPLE),
            ),
            Some(lines) => {
                let last = lines.len() - 1;
                body.children(lines.iter().enumerate().map(|(at, line)| {
                    self.item_line(line, setting, away, cx)
                        .when(at < last, |d| d.border_b_1())
                }))
            }
        };
        let ask =
            div().pt(style::r(12.)).flex().child(
                button("settings-item-ask", "Ask an agent")
                    .debug_selector(|| "settings-item-ask".to_owned())
                    .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                        cx.emit(SettingsEvent::AskForStatusItem)
                    })),
            );
        body.when(self.items.lines.is_some(), |d| {
            d.child(self.hold("status-ask", ask, cx))
        })
    }

    fn item_line(
        &self,
        line: &Line,
        setting: Option<&Setting>,
        away: Option<Away>,
        cx: &Context<Self>,
    ) -> Div {
        let file = &line.file;
        let switches = Switches::read(cx);
        let on = (switches.and_then(|s| s.changing.get(file)))
            .map_or(!matches!(line.state, StatusItemState::Off {}), |c| c.want);
        let locked = match setting {
            Some(setting) => lock_reason(away, setting),
            None => away.map(|away| match away {
                Away::Daemon => "chasmd isn't connected.",
                Away::File => "config.yaml doesn't read. Fix the file first.",
            }),
        };
        let note = |at: String, tone: Rgba, text: String| {
            div()
                .min_w_0()
                .ty(style::ty::CAPTION)
                .text_color(tone)
                .child(Cut::new(format!("settings-status-{at}-{file}"), text))
        };
        let refused = (switches.and_then(|s| s.refused.get(file)))
            .map(|why| format!("Not switched: {why}"))
            .or_else(|| self.items.refused.get(file).cloned());
        let (tone, stderr) = match &line.state {
            StatusItemState::Failed { error, stderr, .. } => (
                style::fail(),
                stderr.as_ref().map(|stderr| format!("{error}\n{stderr}")),
            ),
            _ => (style::muted(), None),
        };
        let words = state_words(&line.state, crate::sidebar::now_ms());
        let about = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .items_start()
            .gap(style::r(4.))
            .child(
                div()
                    .max_w_full()
                    .flex()
                    // The state goes below a name it doesn't fit beside.
                    .flex_wrap()
                    .items_center()
                    .gap_x(style::r(8.))
                    .child(
                        div()
                            .max_w_full()
                            .min_w_0()
                            .ty(style::ty::UI)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(style::text())
                            .child(Cut::new(
                                format!("settings-status-name-{file}"),
                                line.name.clone(),
                            )),
                    )
                    .child(
                        div()
                            .max_w_full()
                            .min_w_0()
                            .ty_beside(style::ty::LABEL, style::ty::UI, cx)
                            .text_color(tone)
                            .child(
                                Cut::new(format!("settings-status-state-{file}"), words)
                                    .more(stderr),
                            ),
                    ),
            )
            .children(self.items.pictures.get(file).map(|(picture, words)| {
                OnTheBar::new(
                    format!("settings-status-picture-{file}"),
                    picture.clone(),
                    words.clone(),
                )
            }))
            .children((line.warnings.iter().enumerate()).map(|(at, warning)| {
                note(format!("warning-{at}"), style::wait(), warning.clone()).max_w_full()
            }))
            .children(
                refused.map(|why| note("refused".to_owned(), style::fail(), why).max_w_full()),
            );
        let flips = file.clone();
        let switch = toggle(&format!("item-switch-{file}"), on, locked.is_some())
            .children(maybe_target(|| format!("settings-item-switch-{file}")))
            .when_some(locked, |d, why| {
                d.tooltip(move |_, cx| crate::tooltip::text(why, cx))
            })
            .when(locked.is_none(), |d| {
                d.on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    let file = flips.clone();
                    Switches::global(cx).update(cx, |s, cx| s.flip(file, !on, cx));
                }))
            });
        self.hold(&format!("status-{file}"), div(), cx)
            .children(maybe_target(|| format!("settings-item-{file}")))
            .py(style::r(11.))
            .flex()
            .items_start()
            .gap(style::r(16.))
            .border_color(style::border())
            .child(about)
            .child(
                div()
                    .flex_none()
                    .h(style::r(22.))
                    .flex()
                    .items_center()
                    .gap(style::r(8.))
                    .child(self.item_menu(line, on, away == Some(Away::Daemon), cx))
                    .child(switch),
            )
    }

    /// The button at the end of an item's line and the menu it opens.
    fn item_menu(&self, line: &Line, on: bool, away: bool, cx: &Context<Self>) -> Div {
        let open = self.items.menu.as_ref() == Some(&line.file);
        let owner = (cx.entity_id(), "status-item", line.file.clone());
        let id = format!("settings-item-menu-{}", line.file);
        let focus = self.handle(&id, cx).tab_stop(true);
        let menu = open.then(|| {
            let items = [
                MenuItem::action("Open program", Pick::Open),
                MenuItem::action("Restart", Pick::Restart).enabled(on && !away),
                MenuItem::separator(),
                MenuItem::action("Remove", Pick::Remove)
                    .enabled(!away)
                    .danger(true),
            ];
            let (this, dismiss) = (cx.entity().downgrade(), cx.entity().downgrade());
            let (back, line) = (focus.clone(), line.clone());
            let returns = focus.clone();
            anchored_menu(
                menu_panel(
                    &items,
                    move |pick: Pick, window, cx| {
                        let _ = this.update(cx, |this, cx| {
                            window.focus(&back, cx);
                            this.pick_for_item(&line, pick, cx);
                        });
                    },
                    move |window, cx| {
                        let _ = dismiss.update(cx, |this, cx| {
                            window.focus(&returns, cx);
                            this.items.menu = None;
                            cx.notify();
                        });
                    },
                )
                .owner(owner.clone()),
            )
            .anchor(gpui::Anchor::TopRight)
            .offset_y(style::r(4.))
        });
        let opens = line.file.clone();
        let (name, selector) = (id.clone(), id.clone());
        div()
            .relative()
            .flex_none()
            .child(
                div()
                    .id(SharedString::from(id))
                    .debug_selector(move || selector.clone())
                    .map(stop)
                    .track_focus(&focus)
                    .relative()
                    .children(maybe_target(|| name))
                    .size(style::r(22.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(style::radius::R5)
                    .cursor_pointer()
                    .when(open, |d| d.bg(style::sel()))
                    .hover(|s| s.bg(style::hover()))
                    .child(icon(Icon::More, style::icon::I14).text_color(style::muted()))
                    .on_menu_click(
                        owner,
                        cx.listener(move |this, _, _, cx| {
                            this.items.menu = match this.items.menu.take() {
                                Some(open) if open == opens => None,
                                _ => Some(opens.clone()),
                            };
                            cx.notify();
                        }),
                    ),
            )
            .children(menu.map(|m| div().absolute().bottom_0().right_0().child(m)))
    }

    /// The heading over the user's own items.
    pub(super) fn items_heading() -> Div {
        group_heading("Your own items", false)
    }
}

#[cfg(test)]
mod tests {
    use chasm_client::Event;
    use chasm_protocol::{Rejection, Row as WireRow, ServerMsg, SubId, TopicSnapshot};
    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    use super::super::Section;
    use super::super::tests::publish_config;
    use super::*;

    #[test]
    fn a_programs_state_reads_in_words() {
        let min = 60_000;
        let running = |ms| state_words(&StatusItemState::Running { since_ms: 0 }, ms);
        assert_eq!(running(20_000), "Running");
        assert_eq!(running(5 * min), "Running for 5 min");
        assert_eq!(running(200 * min), "Running for 3 h");
        assert_eq!(running(3 * 1440 * min), "Running for 3 days");
        let waiting = |ms| state_words(&StatusItemState::Waiting { again_ms: ms }, 0);
        assert_eq!(waiting(39_500), "Runs again in 40 s");
        assert_eq!(waiting(0), "Runs again now");
        // Nothing to count, nothing to wake up for.
        let next = |state| changes_in([state].into_iter(), 0).map(|d| d.as_millis());
        assert_eq!(
            next(StatusItemState::Waiting { again_ms: 39_500 }),
            Some(500)
        );
        assert_eq!(
            next(StatusItemState::Running { since_ms: -1000 }),
            Some(59_000)
        );
        assert_eq!(next(StatusItemState::Off {}), None);
        assert_eq!(next(StatusItemState::Waiting { again_ms: 0 }), None);
    }

    fn publish(
        hub: &Entity<SyncHub>,
        sub: u32,
        items: &[(&str, StatusItemState)],
        cx: &mut VisualTestContext,
    ) {
        let rows = (items.iter())
            .map(|(file, state)| {
                WireRow::StatusItem(Box::new(StatusItemRow {
                    file: (*file).to_owned(),
                    path: format!("/Users/me/.config/chasm/statusbar/{file}"),
                    state: state.clone(),
                    picture: None,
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
        cx.run_until_parked();
    }

    fn shown(
        cx: &mut TestAppContext,
    ) -> (
        Entity<SettingsPage>,
        Entity<SyncHub>,
        &mut VisualTestContext,
    ) {
        cx.update(|cx| {
            chasm_ui::theme::init(cx);
            chasm_ui::menu::init(cx);
            SyncHub::init_offline(cx);
            super::super::init(cx);
        });
        let hub = cx.update(|cx| SyncHub::global(cx));
        let (page, cx) =
            cx.add_window_view(|window, cx| SettingsPage::new(hub.clone(), window, cx));
        publish_config(&hub, "", 1, cx);
        (page, hub, cx)
    }

    fn click(id: &'static str, cx: &mut VisualTestContext) {
        let at = cx.debug_bounds(id).expect(id).center();
        cx.simulate_click(at, Modifiers::default());
        cx.run_until_parked();
    }

    /// What was asked of the item, in order.
    fn acts(hub: &Entity<SyncHub>, cx: &mut VisualTestContext) -> Vec<StatusItemAct> {
        hub.read_with(cx, |hub, _| {
            (hub.acted().iter())
                .filter_map(|(_, a)| match a {
                    Action::StatusItem { act, .. } => Some(act.clone()),
                    _ => None,
                })
                .collect()
        })
    }

    fn answer(hub: &Entity<SyncHub>, result: ActResult, cx: &mut VisualTestContext) {
        hub.update(cx, |hub, cx| {
            let action_id = hub.acted().last().unwrap().0;
            hub.apply_events(vec![Event::Ack { action_id, result }], cx);
        });
        cx.run_until_parked();
    }

    const DONE: ActResult = ActResult::Done {
        created: None,
        draft_rev: None,
    };

    fn on() -> StatusItemState {
        StatusItemState::Running { since_ms: 0 }
    }

    #[gpui::test]
    fn the_items_are_held_only_while_their_section_shows(cx: &mut TestAppContext) {
        let (page, hub, cx) = shown(cx);
        let holders = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            hub.read_with(cx, |hub, _| hub.holders(&Topic::StatusBar {}))
        };
        assert_eq!(holders(cx), 0);
        page.update(cx, |page, cx| page.show(Section::StatusBar, cx));
        assert_eq!(holders(cx), 1);
        // How plan usage is drawn is set here, and an agent can be asked.
        publish(&hub, 900, &[], cx);
        assert!(
            cx.debug_bounds("settings-ui.usage_meters-columns")
                .is_some()
        );
        assert!(cx.debug_bounds("settings-item-ask").is_some());
        page.update(cx, |page, cx| page.show(Section::Sidebar, cx));
        assert_eq!(holders(cx), 0);
    }

    /// Off, on and off again before chasmd has answered: one change is on
    /// its way at a time, and the last click is the last one sent, though
    /// the page closed meanwhile.
    #[gpui::test]
    fn quick_switching_ends_as_the_last_click_said(cx: &mut TestAppContext) {
        const SWITCH: &str = "settings-item-switch-disk.py";
        let (page, hub, cx) = shown(cx);
        page.update(cx, |page, cx| page.show(Section::StatusBar, cx));
        publish(&hub, 900, &[("disk.py", on())], cx);
        let to = |on| StatusItemAct::Switch { on };
        for _ in 0..2 {
            click(SWITCH, cx);
        }
        assert_eq!(acts(&hub, cx), [to(false)]);
        page.update(cx, |page, cx| page.show(Section::Sidebar, cx));
        answer(&hub, DONE, cx);
        assert_eq!(acts(&hub, cx), [to(false), to(true)]);
        answer(&hub, DONE, cx);
        assert_eq!(acts(&hub, cx).len(), 2);
    }

    #[gpui::test]
    fn a_refused_switch_goes_back_and_says_why(cx: &mut TestAppContext) {
        const SWITCH: &str = "settings-item-switch-disk.py";
        let (page, hub, cx) = shown(cx);
        page.update(cx, |page, cx| page.show(Section::StatusBar, cx));
        publish(&hub, 900, &[("disk.py", on())], cx);
        click(SWITCH, cx);
        let wants = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let switches = Switches::read(cx).unwrap();
                (
                    switches.changing.get("disk.py").map(|c| c.want),
                    switches.refused.get("disk.py").cloned(),
                )
            })
        };
        assert_eq!(wants(cx), (Some(false), None));
        let reason = Rejection::CannotWriteConfig {
            reason: "the file is read-only".into(),
        };
        answer(&hub, ActResult::Rejected { reason }, cx);
        let (want, why) = wants(cx);
        assert_eq!(want, None);
        assert!(why.unwrap().contains("the file is read-only"));
        // The next click starts over, and holds until the item agrees.
        click(SWITCH, cx);
        answer(&hub, DONE, cx);
        assert_eq!(wants(cx), (Some(false), None));
        publish(&hub, 901, &[("disk.py", StatusItemState::Off {})], cx);
        assert_eq!(wants(cx), (None, None));
    }

    /// Tab and Return reach an item's menu, and Escape closes the menu
    /// before the page.
    #[gpui::test]
    fn the_menu_works_from_the_keyboard(cx: &mut TestAppContext) {
        let (page, hub, cx) = shown(cx);
        page.update_in(cx, |page, window, cx| {
            page.show(Section::StatusBar, cx);
            window.focus(&page.focus, cx);
        });
        publish(&hub, 900, &[("disk.py", on())], cx);
        let on_menu = |cx: &mut VisualTestContext| {
            page.update_in(cx, |page, window, cx| {
                page.handle("settings-item-menu-disk.py", cx)
                    .is_focused(window)
            })
        };
        for _ in 0..40 {
            if on_menu(cx) {
                break;
            }
            cx.simulate_keystrokes("tab");
        }
        assert!(on_menu(cx));
        let press = |key: &'static str, cx: &mut VisualTestContext| {
            let keystroke = gpui::Keystroke::parse(key).unwrap();
            cx.simulate_event(gpui::KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            });
            cx.simulate_event(gpui::KeyUpEvent { keystroke });
            cx.run_until_parked();
        };
        let open = |cx: &mut VisualTestContext| page.read_with(cx, |p, _| p.items.menu.is_some());
        press("enter", cx);
        assert!(open(cx));
        press("escape", cx);
        assert!(!open(cx) && on_menu(cx));
        press("enter", cx);
        // Open program, Restart.
        cx.simulate_keystrokes("down down enter");
        cx.run_until_parked();
        assert_eq!(acts(&hub, cx), [StatusItemAct::Restart {}]);
    }
}
