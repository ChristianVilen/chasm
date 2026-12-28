//! The page of an automation in the main area: what it is and when it next
//! runs, one of its runs with how that went, and the run's chat.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use chasm_model::SessionId;
use chasm_protocol::{
    ActResult, Action, AutomationLate, AutomationRow, AutomationRunRow, SessionStatus,
};
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, FontWeight, InteractiveElement as _,
    IntoElement as _, ParentElement as _, SharedString, StatefulInteractiveElement as _,
    Styled as _, Task, div, prelude::FluentBuilder as _,
};

use super::Shell;
use super::automation_commands::OpenEditor;
use crate::chat::ui;
use crate::icons::{Icon, icon, status_icon};
use crate::sidebar;
use crate::sidebar::automations::{self as words, Look, Next};
use crate::style::{self, Typed as _};
use crate::workspace::{AutomationKey, RunKey, Selection};

/// What the pages of automations keep beside the `Index`.
#[derive(Default)]
pub(super) struct Automations {
    /// The automation on screen as it was last, for once it is deleted.
    pub(super) shown: Option<AutomationRow>,
    /// The editors open, each shown in the place of its automation's page.
    pub(super) editors: HashMap<AutomationKey, OpenEditor>,
    /// What the last window left unsaved was taken up.
    pub(super) took_kept: bool,
    /// The one to edit once chasmd told its prompt.
    pub(super) opening: Option<AutomationKey>,
    /// Those the user deleted here, and whether they are gone yet.
    pub(super) deleting: HashMap<AutomationKey, bool>,
    /// The page to show again once the `Index` has its automation back.
    pub(super) reopen: Option<Selection>,
    /// Runs chasmd was told the user saw.
    told_seen: HashSet<RunKey>,
    /// Draws the page again when a time on it changes.
    tick: Option<Task<()>>,
    pub(super) list: super::automation_runs::Runs,
    /// How the worktree of the run on screen can be restored.
    pub(super) removed: Option<super::automation_tree::Removed>,
}

/// The height of a window whose page shows its facts over a run's chat:
/// below it, as with large text, they would leave the chat no room.
pub(crate) const ROOMY_H: f32 = 600.;

/// The run of `row` that `run` names, where the `Index` has it.
pub(super) fn listed(row: &AutomationRow, run: RunKey) -> Option<&AutomationRunRow> {
    words::runs(row).find(|r| RunKey::of(&r.id) == Some(run))
}

pub(super) fn latest(row: &AutomationRow) -> Option<RunKey> {
    RunKey::of(&row.latest.as_ref()?.id)
}

/// Draws the view again at `due_ms`, unless the task is dropped before.
pub(super) fn draw_again_at<T: 'static>(due_ms: i64, cx: &mut Context<T>) -> Task<()> {
    let delay = Duration::from_millis((due_ms - sidebar::now_ms()).max(0) as u64);
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(delay).await;
        let _ = this.update(cx, |_, cx| cx.notify());
    })
}

impl Shell {
    pub(super) fn run_row(&self, id: AutomationKey, run: RunKey) -> Option<&AutomationRunRow> {
        (self.model.automation(id))
            .and_then(|row| listed(row, run))
            .or_else(|| self.automations.list.get(id, run))
    }

    /// The chat of the run `selection` shows; `None` while the run has
    /// none, and once that is deleted.
    pub(super) fn run_chat(&self, selection: Selection) -> Option<SessionId> {
        let Selection::Automation { id, run: Some(run) } = selection else {
            return None;
        };
        self.model.automation(id)?;
        if !self.loaded || self.automations.editors.contains_key(&id) {
            return None;
        }
        let row = self.run_row(id, run)?;
        // The `Index` may name a new run's chat before it has its row.
        row.session
            .filter(|s| row.outcome.is_none() || self.all.agent(*s).is_some())
    }

    /// Keeps the page to what the `Index` has now: an automation that never
    /// ran shows its first run once there is one.
    pub(super) fn settle_automation(&mut self) {
        let Some(Selection::Automation { id, run }) = self.loose else {
            self.automations.shown = None;
            return;
        };
        let Some(row) = self.model.automation(id) else {
            return;
        };
        let first = latest(row);
        self.automations.shown = Some(row.clone());
        if run.is_none() && first.is_some() {
            self.show_run_instead(id, first);
        }
    }

    /// The page shows `run` in the place of the one it showed, which is no
    /// step to go back from.
    pub(super) fn show_run_instead(&mut self, id: AutomationKey, run: Option<RunKey>) {
        let Some(from) = self.loose else { return };
        let to = Selection::Automation { id, run };
        self.loose = Some(to);
        self.focus_selected = true;
        self.replace_visits(from, to);
    }

    /// The connection or the `Index` changed: what chasmd couldn't answer
    /// is asked again.
    pub(super) fn retry_automation(&mut self) {
        self.automations.list.retry();
        self.automations.removed.take_if(|r| r.unknown);
    }

    /// The automation of the run `session` is the chat of, once the run
    /// ended.
    pub(super) fn ended_run(&self, session: SessionId) -> Option<AutomationKey> {
        let (id, run) = self.all.agent(session)?.run_of?;
        self.model.automation(id)?;
        // One that goes on is its automation's latest.
        let ended = (self.run_row(id, run)).is_none_or(|run| run.outcome.is_some());
        ended.then_some(id)
    }

    /// Fetches the runs of the automation on screen, tells
    /// chasmd once the user sees how it ended, and keeps its times right.
    pub(super) fn sync_automation(&mut self, cx: &mut Context<Self>) {
        self.sync_editors(cx);
        self.tell_peers_editors(cx);
        self.sync_removed(cx);
        let chats: Vec<_> = self.mounted_chats().cloned().collect();
        let mut cards = false;
        for chat in chats {
            self.tell_automation_cards(&chat, cx);
            cards |= !chat.read(cx).automations_shown(cx).is_empty();
        }
        let page = self.sync_page(cx);
        // A card says its next run by the day.
        let day = cards.then(|| sidebar::automations::day_after(sidebar::now_ms()));
        let due = page.into_iter().chain(day.flatten()).min();
        self.automations.tick = due.map(|due| draw_again_at(due, cx));
    }

    /// Follows the automation's page on screen; when what it shows next
    /// reads differently.
    fn sync_page(&mut self, cx: &mut Context<Self>) -> Option<i64> {
        let Some(shown @ Selection::Automation { id, run }) = self.loose else {
            return None;
        };
        self.model.automation(id)?;
        self.sync_runs(id, run, cx);
        let known = run.and_then(|run| self.run_row(id, run)).cloned();
        let in_view = self.run_chat(shown).map_or(shown, Selection::Agent);
        if let Some((run, known)) = run.zip(known.as_ref())
            && known.outcome.is_some()
            && !known.seen
            && self.hub.read(cx).state().connected()
            && self.visible_leaves().contains(&in_view)
            && self.automations.told_seen.insert(run)
        {
            let action = Action::MarkAutomationRunSeen { run: run.id() };
            self.act_then(action, cx, move |shell, _, result, _| match result {
                ActResult::Rejected { .. } => {
                    shell.automations.told_seen.remove(&run);
                }
                _ => shell.automations.list.saw(run),
            });
        }
        let now = sidebar::now_ms();
        let step = 60_000;
        Some(match known.filter(|r| r.outcome.is_none()) {
            Some(r) if now - r.begun_ms < step => now + 1_000,
            Some(r) => now + step - (now - r.begun_ms) % step,
            None => now + step - now % step,
        })
    }

    /// Shows the automation the window before this one had in view, once
    /// the window knows what there is.
    pub(super) fn open_last_place(&mut self) {
        if self.unloaded() {
            return;
        }
        if let Some(last) = self.place_to_open.take()
            && self.loose.is_none()
            && self.listed(last)
        {
            self.loose = Some(last);
            self.focus_selected = true;
            self.settle_automation();
        }
    }
}

/// What stands in the place of a chat.
struct Empty {
    glyph: Icon,
    title: SharedString,
    text: SharedString,
}

fn empty(glyph: Icon, title: impl Into<SharedString>, text: impl Into<SharedString>) -> Empty {
    Empty {
        glyph,
        title: title.into(),
        text: text.into(),
    }
}

impl Empty {
    fn element(self) -> AnyElement {
        div()
            .debug_selector(|| "automation-empty".into())
            .children(crate::dev_control::maybe_target(|| "automation-empty"))
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(style::space::S6)
            .px(style::column::GUTTER)
            .text_center()
            .child(icon(self.glyph, style::icon::I22).text_color(style::faint()))
            .child(
                div()
                    .ty(style::ty::BODY)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(style::text())
                    .child(self.title),
            )
            .child(
                div()
                    .max_w(style::r(420.))
                    .ty(style::ty::LABEL)
                    .text_color(style::muted())
                    .child(self.text),
            )
            .into_any_element()
    }
}

/// How a run ended, for one with something to say of it.
fn result_line(run: &AutomationRunRow) -> Option<Div> {
    let look = Look::of(run);
    let tint = match look {
        Look::Going | Look::Stopped => return None,
        Look::Quiet => None,
        Look::Finding => Some(style::accent()),
        Look::Failed => Some(style::fail()),
    };
    let (border, ground) = match tint {
        Some(tint) => (
            style::mix(tint, 0.55, style::border()),
            style::mix(tint, 0.07, style::panel()),
        ),
        None => (style::border(), style::panel()),
    };
    let (glyph, color) = look.glyph();
    let line = div()
        .debug_selector(|| "automation-result".into())
        .relative()
        .children(crate::dev_control::maybe_target(|| "automation-result"))
        .flex()
        .gap(style::space::S10)
        .px(style::space::S12)
        .py(style::space::S10)
        .border_1()
        .border_color(border)
        .rounded(style::radius::R9)
        .bg(ground)
        .child(
            div()
                .flex_none()
                .h(style::ty::BODY.line)
                .flex()
                .items_center()
                .child(status_icon(glyph, style::icon::I14, color)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .ty(style::ty::BODY)
                .text_color(match tint {
                    Some(_) => style::strong(),
                    None => style::text(),
                })
                .child(SharedString::from(words::result(run)?)),
        );
    Some(line)
}

/// What is said of a run beside its time; `runs` is how many there are and
/// `elsewhere` where it worked, if not where its automation does now.
fn run_meta(run: &AutomationRunRow, runs: u32, elsewhere: Option<String>) -> String {
    let late = run.late.map(|late| {
        let why = match late {
            AutomationLate::Asleep => "the machine was asleep",
            AutomationLate::Down => "Chasm wasn't running",
        };
        format!("ran {}, {why}", words::time_of_day(run.begun_ms))
    });
    let by_hand = run.due_ms.is_none().then(|| "started with Run now".into());
    let skipped = match run.skipped {
        0 => None,
        1 => Some("the next run was skipped".to_owned()),
        n => Some(format!("the next {n} runs were skipped")),
    };
    let stopped = (Look::of(run) == Look::Stopped).then(|| "stopped by you".to_owned());
    let number = format!("Run {} of {}", run.n, runs.max(run.n));
    let parts = [Some(number), by_hand, late, elsewhere, skipped, stopped];
    parts.into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

impl Shell {
    /// What this machine or the server is called.
    pub(super) fn machine(&self, cx: &App) -> String {
        match crate::hosts::HostRegistry::try_global(cx) {
            Some(reg) => reg.read(cx).host_display_name(self.host.id()).to_owned(),
            None => crate::hosts::local_display_name().into(),
        }
    }

    pub(super) fn automation_page(
        &self,
        id: AutomationKey,
        run: Option<RunKey>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let page = div()
            .debug_selector(|| "automation-page".into())
            .relative()
            .children(crate::dev_control::maybe_target(|| "automation-page"))
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col();
        if let Some(open) = self.automations.editors.get(&id) {
            return page.child(open.view.clone()).into_any_element();
        }
        let Some(row) = self.model.automation(id) else {
            let none = empty(Icon::Automation, "Loading…", "");
            return page.child(none.element()).into_any_element();
        };
        let now = sidebar::now_ms();
        let project = words::project_name(row, &self.model).unwrap_or("its project");
        let known = run.and_then(|run| self.run_row(id, run));
        let compact = self.compact_run();
        let page = page
            .child(self.automation_header(id, row, project, cx))
            .when(!compact, |page| {
                page.child(self.automation_bar(id, row, run, now, cx))
            });
        let away = self.automations_offline(cx).is_some_and(|o| o.server);
        // The window's banner says why it isn't there.
        let unconnected = || div().flex_1().into_any_element();
        let Some(run) = run else {
            let body = match away && !self.has_prompt(id) {
                true => unconnected(),
                false => self.automation_prompt(id),
            };
            return page.child(body).into_any_element();
        };
        let Some(known) = known else {
            let none = match self.automations.list.failed {
                _ if away => unconnected(),
                true => empty(Icon::StatusFailed, "Couldn't load the run", "").element(),
                false => chasm_ui::fade::after_loading_delay(
                    SharedString::from(format!("run-loading-{}", run.id().0)),
                    empty(Icon::Clock, "Loading the run…", "").element(),
                )
                .into_any_element(),
            };
            return page.child(none).into_any_element();
        };
        let chat = (self.run_chat(Selection::Automation { id, run: Some(run) }))
            .and(self.loose_chat.clone());
        let body = match chat {
            Some(chat) => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(self.pane_replay.child(chat))
                .into_any_element(),
            None => match (known.session, &known.outcome) {
                (Some(_), _) | (None, None) if !self.loaded => unconnected(),
                (Some(_), Some(_)) => empty(
                    Icon::Messages,
                    "Chat deleted",
                    "A run's chat is deleted 30 days after its last message.",
                )
                .element(),
                (None, Some(chasm_protocol::AutomationOutcome::Stopped {})) => empty(
                    Icon::Messages,
                    "No chat",
                    "The run was stopped before its agent started.",
                )
                .element(),
                // Its result says that the agent couldn't start.
                (None, Some(_)) | (_, None) => div().flex_1().into_any_element(),
            },
        };
        page.child(self.run_head(id, row, run, known, now, cx))
            .child(body)
            .into_any_element()
    }

    /// Whether the chat on a run's page needs the room: the pane is short,
    /// and the run goes or its chat asks something. The runs and the next
    /// one then share the day's line, without how the run ended.
    pub(super) fn compact_run(&self) -> bool {
        if !self.main_short || self.loose_chat.is_none() {
            return false;
        }
        let Some(Selection::Automation { id, run: Some(run) }) = self.loose else {
            return false;
        };
        self.run_row(id, run).is_some_and(|run| {
            let agent = run.session.and_then(|s| self.model.agent(s));
            run.outcome.is_none() || agent.is_some_and(|a| a.asks_the_user())
        })
    }

    /// The line over a run's chat, with the steps to the others, and how
    /// the run ended.
    fn run_head(
        &self,
        id: AutomationKey,
        row: &AutomationRow,
        run: RunKey,
        known: &AutomationRunRow,
        now: i64,
        cx: &Context<Self>,
    ) -> Div {
        let compact = self.compact_run();
        let agent = known.session.and_then(|s| self.model.agent(s));
        // The composer stops an agent at work. A run waiting for CI or a
        // wake-up has none.
        let at_work = |a: &sidebar::model::AgentRow| {
            let turn = matches!(
                a.status,
                SessionStatus::Working {} | SessionStatus::Blocked {}
            );
            turn || a.underway
        };
        let stop = (known.outcome.is_none() && agent.is_some_and(|a| !at_work(a))).then(|| {
            let online = self.hub.read(cx).state().connected();
            ui::small_button("automation-stop-run", "Stop", ui::Tone::Secondary, online).when(
                online,
                |b| {
                    b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.stop_automation_run(run, cx)
                    }))
                },
            )
        });
        let latest = row.latest.as_ref();
        let newer = latest.filter(|l| l.n > known.n && !compact).map(|latest| {
            let at = words::when(latest.due_ms.unwrap_or(latest.begun_ms), now);
            ui::text_button("automation-latest", format!("Latest run · {at}"), true)
                .debug_selector(|| "automation-latest".into())
                .relative()
                .children(crate::dev_control::maybe_target(|| "automation-latest"))
                .when_some(RunKey::of(&latest.id), |b, latest| {
                    b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        let latest = Some(latest);
                        this.show(Selection::Automation { id, run: latest }, cx);
                    }))
                })
        });
        let elsewhere = (agent.and_then(|a| a.project.as_ref()))
            .filter(|project| **project != row.project)
            .and_then(|project| self.model.projects.iter().find(|p| p.id == *project))
            .map(|p| format!("in {}", p.name));
        let runs = latest.map_or(known.n, |l| l.n);
        let tree = self.run_tree(known, now, cx).filter(|_| !compact);
        // In a narrow window its buttons take a row of their own, which
        // would sit on the chat.
        let below = match self.main_narrow && tree.is_some() {
            true => style::space::S14,
            false => style::space::S8,
        };
        let line = div()
            .min_h(style::height::H26)
            .flex()
            .when(!compact, |d| d.flex_wrap())
            .when(compact, |d| d.whitespace_nowrap())
            .items_center()
            .gap_x(style::space::S8)
            .child(self.run_steps(id, run, cx))
            .child(
                div()
                    .flex_none()
                    .ty(style::ty::BODY)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(style::strong())
                    .child(SharedString::from(words::when_title(
                        known.due_ms.unwrap_or(known.begun_ms),
                        now,
                    ))),
            )
            .map(|d| match compact {
                false => d.child(
                    div()
                        .min_w_0()
                        .ty(style::ty::LABEL)
                        .text_color(style::faint())
                        .child(SharedString::from(run_meta(known, runs, elsewhere))),
                ),
                true => d
                    .ty(style::ty::LABEL)
                    .text_color(style::muted())
                    .child(self.run_strip(id, Some(run), cx))
                    .children(self.automation_next(row, Some(run), now, cx)),
            })
            .child(div().flex_1())
            .children(newer)
            .children(stop);
        in_column(
            div()
                .pt(style::space::S14)
                .pb(below)
                .flex()
                .flex_col()
                .gap(style::space::S10)
                .child(line)
                .children(result_line(known).filter(|_| !compact))
                .children(tree),
        )
    }

    /// When the automation next runs, or what keeps it from that, as far as
    /// the page doesn't say it elsewhere.
    fn automation_next(
        &self,
        row: &AutomationRow,
        shown: Option<RunKey>,
        now: i64,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let offline = self.automations_offline(cx);
        let next = match words::folder_gone(row, &self.model) {
            Some(gone) => Some((String::new(), gone, String::new(), true)),
            // Its header says so.
            None if row.paused.is_some() => None,
            None if offline.is_none() && words::held(row, &self.model).is_some() => {
                Some(if latest(row) == shown {
                    let why = "No new run until this one ends".to_owned();
                    (why, String::new(), String::new(), false)
                } else {
                    (
                        String::new(),
                        "A run waits for you".into(),
                        String::new(),
                        true,
                    )
                })
            }
            None => {
                let next = Next::of(row, &self.model, offline.as_ref(), now);
                Some((next.lead.to_owned(), next.what, next.tail, next.waits))
            }
        };
        next.map(|(lead, what, tail, waits)| {
            let words = |text: String| div().min_w_0().truncate().child(SharedString::from(text));
            div()
                .debug_selector(|| "automation-next".into())
                .min_w_0()
                .flex()
                .gap(style::space::S4)
                .when(!lead.is_empty(), |d| d.child(words(lead)))
                .when(!what.is_empty(), |d| {
                    d.child(
                        words(what)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(match waits {
                                true => style::wait(),
                                false => style::text(),
                            }),
                    )
                })
                .when(!tail.is_empty(), |d| {
                    d.child(words(tail).flex_shrink(1000.).text_color(style::faint()))
                })
        })
    }

    /// The automation's runs, and when it next runs.
    fn automation_bar(
        &self,
        id: AutomationKey,
        row: &AutomationRow,
        shown: Option<RunKey>,
        now: i64,
        cx: &Context<Self>,
    ) -> Div {
        div()
            .flex_none()
            .h(style::r(44.))
            .px(style::space::S20)
            .flex()
            .items_center()
            .gap(style::space::S12)
            .bg(style::panel())
            .border_b_1()
            .border_color(style::border())
            .whitespace_nowrap()
            .ty(style::ty::LABEL)
            .text_color(style::muted())
            .child(self.run_strip(id, shown, cx))
            .children(self.automation_next(row, shown, now, cx))
    }

    fn automation_header(
        &self,
        id: AutomationKey,
        row: &AutomationRow,
        project: &str,
        cx: &Context<Self>,
    ) -> Div {
        let title = div()
            .min_h(style::height::H26)
            .flex()
            // In a short pane the name is cut before the buttons take a row.
            .when(!self.compact_run(), |d| d.flex_wrap())
            .gap_y(style::space::S4)
            .items_center()
            .gap(style::space::S9)
            .child(words::tile(22., style::icon::I14))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .ty(style::ty::TITLE)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(style::strong())
                    .child(SharedString::from(row.name.clone())),
            )
            .when(row.paused.is_some(), |d| {
                d.child(
                    div()
                        .flex_none()
                        .h(style::height::H18)
                        .px(style::space::S7)
                        .flex()
                        .items_center()
                        .rounded(style::radius::R9)
                        .bg(style::wash())
                        .ty(style::ty::CAPTION)
                        .text_color(style::muted())
                        .child("Paused"),
                )
            })
            .child(div().flex_1())
            .child(self.automation_buttons(id, row, cx));
        let fact = |glyph: AnyElement| {
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(style::space::S6)
                .child(glyph)
        };
        let glyph = |of: Icon| {
            icon(of, style::icon::I13)
                .text_color(style::faint())
                .into_any_element()
        };
        let strong = |text: String| {
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_color(style::text())
                .child(SharedString::from(text))
        };
        let place = words::place_words(row, &self.model).map(crate::fmt::capitalised);
        let agent = words::agent_words(row).join(" · ");
        let machine_glyph = match self.host.id().is_local() {
            true => Icon::Laptop,
            false => Icon::Server,
        };
        let facts = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(style::r(23.))
            .gap_y(style::space::S2)
            .ty(style::ty::LABEL)
            .text_color(style::muted())
            .child(fact(glyph(Icon::Clock)).child(strong(self.schedule_words(row, cx))))
            .child(
                fact(glyph(machine_glyph))
                    .child("Runs on")
                    .child(strong(self.machine(cx)))
                    .child(glyph(Icon::ChevronRight))
                    .child(SharedString::from(project.to_owned())),
            )
            .children(place.map(|text| fact(glyph(Icon::Branch)).child(text)))
            .child(
                fact(
                    crate::harness::mark(row.harness, style::icon::I13, style::muted(), 1.)
                        .into_any_element(),
                )
                .child(row.harness.display_name())
                .child(
                    div()
                        .text_color(style::faint())
                        .child(SharedString::from(agent)),
                ),
            );
        div()
            .flex_none()
            .px(style::space::S20)
            .pt(style::space::S12)
            .pb(style::space::S10)
            .flex()
            .flex_col()
            .gap(style::space::S5)
            .border_b_1()
            .border_color(style::border())
            .child(title)
            .when(!(self.main_short && self.loose_chat.is_some()), |d| {
                d.child(facts)
            })
    }
}

/// `content` in the column the chat's messages have.
fn in_column(content: Div) -> Div {
    div()
        .flex_none()
        .w_full()
        .px(style::column::GUTTER)
        .child(content.w_full().max_w(style::column::MAX_WIDTH).mx_auto())
}
