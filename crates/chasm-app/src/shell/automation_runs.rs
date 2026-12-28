//! The runs of the automation on screen: a mark for each of the latest, the
//! list of all of them, and the steps from one to the next.

use std::ops::Range;
use std::rc::Rc;

use chasm_protocol::{
    ActResult, Action, AutomationRow, AutomationRunRow, FetchBody, FetchId, FetchReq,
};
use chasm_ui::float::Floats as _;
use chasm_ui::menu::MenuTrigger as _;
use chasm_ui::tip::Beside as _;
use gpui::{
    AnyElement, ClickEvent, Context, Div, FocusHandle, FontWeight, InteractiveElement as _,
    IntoElement as _, KeyDownEvent, ParentElement as _, Rgba, SharedString,
    StatefulInteractiveElement as _, Styled as _, UniformListScrollHandle, anchored, deferred, div,
    prelude::FluentBuilder as _, px, uniform_list,
};

use super::Shell;
use super::automations::{latest, listed};
use crate::chat::ui;
use crate::fmt::{capitalised, plural};
use crate::icons::{Icon, status_icon};
use crate::sidebar;
use crate::sidebar::automations::{self as words, Look};
use crate::style::{self, Typed as _};
use crate::workspace::{AutomationKey, RunKey, Selection};

/// How many runs are asked for first: more than the marks and the list show
/// at once.
const PAGE: u32 = 60;

/// The most marks in the strip.
const MARKS: usize = 30;

/// How many rows the list shows without scrolling, and a row's height.
const LISTED: f32 = 14.;
const ROW: f32 = 26.;

/// The list, to the button that opens it.
const LIST: &str = "automation-runs";

/// What chasmd told of the automation on screen beside its row.
#[derive(Default)]
pub(super) struct Runs {
    of: Option<AutomationKey>,
    /// Newest first, without gaps.
    pub(super) loaded: Vec<AutomationRunRow>,
    /// chasmd has older ones.
    more: bool,
    prompt: Option<Rc<markup::Document>>,
    /// The automation as it was when the newest were asked for: they are
    /// asked for again once it is another, or the page shows a run that
    /// isn't known: that one.
    asked: Option<(AutomationRow, Option<RunKey>)>,
    /// The request under way, whose answer alone is taken.
    fetching: Option<FetchId>,
    /// chasmd couldn't tell: asked again after the next change.
    pub(super) failed: bool,
    /// The list, while it is open.
    open: Option<List>,
}

struct List {
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    /// The user scrolled to the oldest loaded.
    at_end: bool,
}

impl Runs {
    pub(super) fn retry(&mut self) {
        self.failed = false;
    }

    pub(super) fn get(&self, id: AutomationKey, run: RunKey) -> Option<&AutomationRunRow> {
        let loaded = (self.of == Some(id)).then_some(&self.loaded)?;
        loaded.iter().find(|r| RunKey::of(&r.id) == Some(run))
    }

    pub(super) fn saw(&mut self, run: RunKey) {
        for row in &mut self.loaded {
            row.seen |= RunKey::of(&row.id) == Some(run);
        }
    }

    /// Takes the newest runs, of which `more` are older, in the place of
    /// those it has.
    fn take_newest(&mut self, newest: Vec<AutomationRunRow>, more: bool) {
        let oldest = newest.last().map_or(0, |r| r.n);
        let kept = (self.loaded.iter()).position(|r| r.n < oldest && more);
        let joined = kept.is_some_and(|at| self.loaded[at].n + 1 == oldest);
        let older = match kept.filter(|_| joined) {
            Some(at) => self.loaded.split_off(at),
            None => {
                self.more = more;
                Vec::new()
            }
        };
        self.loaded = newest;
        self.loaded.extend(older);
    }
}

/// How a run's mark looks: its ground, and its border.
fn mark_colors(run: &AutomationRunRow, asks: bool) -> (Rgba, Rgba) {
    let plain = |color| (color, color);
    match Look::of(run) {
        _ if asks => plain(style::wait()),
        Look::Going => plain(style::GlyphTone::Run.color()),
        Look::Quiet => plain(style::alpha(style::faint(), 0.45)),
        Look::Finding if run.seen => plain(style::alpha(style::accent(), 0.5)),
        Look::Finding => plain(style::accent()),
        Look::Failed => plain(style::fail()),
        Look::Stopped => (style::alpha(style::faint(), 0.), style::faint()),
    }
}

impl Shell {
    /// The runs of `id` known here, newest first and without gaps, each as
    /// it was last heard of.
    fn known_runs(&self, id: AutomationKey) -> Vec<&AutomationRunRow> {
        let runs = &self.automations.list;
        let loaded = if runs.of == Some(id) {
            runs.loaded.as_slice()
        } else {
            &[]
        };
        let row = self.model.automation(id);
        let latest = row.and_then(|a| a.latest.as_ref());
        let newer = latest.filter(|l| loaded.first().is_none_or(|r| r.n < l.n));
        (newer.into_iter().chain(loaded))
            .map(|r| {
                RunKey::of(&r.id)
                    .and_then(|key| listed(row?, key))
                    .unwrap_or(r)
            })
            .collect()
    }

    /// How many of the runs of `id` up to its latest aren't known here.
    pub(super) fn unknown_runs(&self, id: AutomationKey) -> u32 {
        let known = self.known_runs(id);
        let latest = known.first().map_or(0, |r| r.n);
        latest.saturating_sub(known.len() as u32)
    }

    pub(super) fn has_prompt(&self, id: AutomationKey) -> bool {
        let runs = &self.automations.list;
        runs.of == Some(id) && runs.prompt.is_some()
    }

    /// Asks chasmd for the runs of `id` that its page needs and hasn't. One
    /// `shown` that chasmd keeps no longer gives way to the latest.
    pub(super) fn sync_runs(
        &mut self,
        id: AutomationKey,
        shown: Option<RunKey>,
        cx: &mut Context<Self>,
    ) {
        if self.automations.list.of != Some(id) {
            self.automations.list = Runs {
                of: Some(id),
                ..Runs::default()
            };
        }
        let Some(row) = self.model.automation(id) else {
            return;
        };
        let known = shown.map(|run| self.run_row(id, run).map(|r| r.n));
        let missing = shown.filter(|_| known == Some(None));
        let runs = &self.automations.list;
        if runs.fetching.is_some() || runs.failed || !self.hub.read(cx).state().connected() {
            return;
        }
        let oldest = runs.loaded.last();
        let (before, limit) = if (runs.asked.as_ref())
            .is_none_or(|(asked, of)| asked != row || (missing.is_some() && *of != missing))
        {
            let have = u32::try_from(runs.loaded.len()).unwrap_or(PAGE);
            (None, have.max(PAGE))
        } else if runs.more
            && (runs.open.as_ref().is_some_and(|l| l.at_end)
                || known.is_some_and(|n| oldest.is_some_and(|r| n.is_none_or(|n| n <= r.n))))
        {
            (oldest.map(|r| r.id.clone()), PAGE)
        } else {
            return;
        };
        let newest = before.is_none();
        let row = row.clone();
        let runs = &mut self.automations.list;
        if newest {
            runs.asked = Some((row, missing));
        }
        let what = FetchReq::Automation {
            automation: id.id(),
            before,
            limit,
        };
        let this = cx.weak_entity();
        let asked = self.hub.clone().update(cx, |hub, _| {
            hub.fetch_then(what, this, move |shell: &mut Self, asked, body, cx| {
                let runs = &mut shell.automations.list;
                if runs.fetching != Some(asked) {
                    return;
                }
                runs.fetching = None;
                if let Ok(FetchBody::Automation { automation }) = body {
                    if newest {
                        let prompt = crate::chat::parse_prompt(&automation.prompt);
                        runs.prompt = Some(Rc::new(prompt));
                        runs.take_newest(automation.runs, automation.more);
                    } else {
                        runs.loaded.extend(automation.runs);
                        runs.more = automation.more;
                        if let Some(list) = &mut runs.open {
                            list.at_end = false;
                        }
                    }
                    if let Some(run) = missing
                        && !runs.more
                        && shell.loose == Some(Selection::Automation { id, run: missing })
                        && shell.run_row(id, run).is_none()
                    {
                        let first = shell.model.automation(id).and_then(latest);
                        shell.show_run_instead(id, first);
                    }
                } else {
                    runs.failed = true;
                    if newest {
                        runs.asked = None;
                    }
                }
                cx.notify();
            })
        });
        self.automations.list.fetching = Some(asked);
    }

    pub(super) fn stop_automation_run(&mut self, run: RunKey, cx: &mut Context<Self>) {
        let action = Action::StopAutomationRun { run: run.id() };
        self.act_then(action, cx, |shell, _, result, cx| {
            if let ActResult::Rejected { reason } = result {
                let why = crate::actions::draft::describe(&reason);
                shell.say_failed(format!("Couldn't stop the run: {why}"), cx);
            }
        });
    }

    fn show_run(&mut self, id: AutomationKey, run: RunKey, cx: &mut Context<Self>) {
        self.automations.list.open = None;
        self.show(Selection::Automation { id, run: Some(run) }, cx);
    }

    /// Whether the agent of `run`, one of `id`'s, waits for the user.
    pub(super) fn run_asks(&self, run: &AutomationRunRow) -> bool {
        (run.session.and_then(|s| self.model.agent(s))).is_some_and(|a| a.asks_the_user())
    }

    /// The runs of `id`: how many there are, which opens their list, and a
    /// mark for each of the latest, or of those around the one `shown`.
    pub(super) fn run_strip(
        &self,
        id: AutomationKey,
        shown: Option<RunKey>,
        cx: &Context<Self>,
    ) -> Div {
        let runs = self.known_runs(id);
        let count = runs.first().map_or(0, |r| r.n);
        let open = self.automations.list.open.is_some();
        let label = match count {
            0 => "No runs yet".to_owned(),
            1 => "1 run".to_owned(),
            n => format!("{n} runs"),
        };
        let button = div()
            .id("automation-runs")
            .debug_selector(|| "automation-runs".into())
            .relative()
            .children(crate::dev_control::maybe_target(|| "automation-runs"))
            .flex_none()
            .h(style::height::H26)
            .px(style::space::S6)
            .ml(-style::space::S6)
            .flex()
            .items_center()
            .gap(style::space::S4)
            .rounded(style::radius::R6)
            .text_color(style::text2())
            .child(SharedString::from(label))
            .when(count > 0, |b| {
                b.child(ui::chevron(true, style::icon::I12))
                    .cursor_pointer()
                    .hover(|s| s.bg(style::hover()))
                    .when(open, |b| b.bg(style::hover()))
                    .on_menu_click(
                        LIST,
                        cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.open_run_list(window, cx)
                        }),
                    )
            });
        let at = runs.iter().position(|r| RunKey::of(&r.id) == shown);
        // Around a run too old for the latest marks, those around it.
        let from = match at {
            Some(at) if at >= MARKS => (at - MARKS / 2).min(runs.len().saturating_sub(MARKS)),
            _ => 0,
        };
        let now = sidebar::now_ms();
        let marks = (runs.iter().skip(from).take(MARKS)).filter_map(|run| {
            let key = RunKey::of(&run.id)?;
            let (ground, border) = mark_colors(run, self.run_asks(run));
            let selected = shown == Some(key);
            let when = words::when_title(run.due_ms.unwrap_or(run.begun_ms), now);
            let tip = SharedString::from(match self.run_words(run) {
                what if what.is_empty() => when,
                what => format!("{when}\n{what}"),
            });
            let target = format!("automation-mark-{}", run.n);
            Some(
                div()
                    .id(SharedString::from(target.clone()))
                    .debug_selector({
                        let target = target.clone();
                        move || target.clone()
                    })
                    .relative()
                    .children(crate::dev_control::maybe_target(|| target))
                    .flex_none()
                    .p(px(1.5))
                    .rounded(style::radius::R3)
                    .border_1()
                    .border_color(match selected {
                        true => style::strong(),
                        false => style::alpha(style::strong(), 0.),
                    })
                    .cursor_pointer()
                    .child(
                        div()
                            .w(style::r(5.))
                            .h(style::r(12.))
                            .rounded(px(1.5))
                            .bg(ground)
                            .border_1()
                            .border_color(border),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.show_run(id, key, cx);
                    }))
                    .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx)),
            )
        });
        // Newest first from the right: an older one that doesn't fit whole
        // wraps out of sight.
        let marks = div()
            .h(style::r(18.))
            .gap_y(style::r(18.))
            .overflow_hidden()
            .flex()
            .flex_row_reverse()
            .flex_wrap()
            .children(marks);
        div()
            .relative()
            .flex_shrink(1e6)
            .flex()
            .items_center()
            .gap(style::space::S8)
            .child(button)
            .when(count > 0, |d| d.child(marks))
            .children(self.run_list(id, &runs, shown, cx))
    }

    /// What `run` came to, or does.
    fn run_words(&self, run: &AutomationRunRow) -> String {
        let agent = run.session.and_then(|s| self.model.agent(s));
        match words::result(run) {
            Some(result) => result,
            None if self.run_asks(run) => (agent.and_then(sidebar::detail))
                .map_or_else(|| "Waiting for you".to_owned(), |what| capitalised(&what)),
            None => agent
                .and_then(|a| words::waits_for(a, sidebar::now_ms()))
                .map_or_else(|| "Running".to_owned(), |what| what.replace('\n', " · ")),
        }
    }

    fn open_run_list(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let Some(Selection::Automation { id, run }) = self.loose else {
            return;
        };
        let list = List {
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            at_end: false,
        };
        let at = (self.known_runs(id).iter()).position(|r| RunKey::of(&r.id) == run);
        if let Some(at) = at {
            (list.scroll).scroll_to_item(at, gpui::ScrollStrategy::Center);
        }
        window.focus(&list.focus, cx);
        self.automations.list.open = Some(list);
        cx.notify();
    }

    fn close_run_list(&mut self, cx: &mut Context<Self>) {
        if self.automations.list.open.take().is_some() {
            self.focus_selected = true;
            cx.notify();
        }
    }

    fn run_list(
        &self,
        id: AutomationKey,
        runs: &[&AutomationRunRow],
        shown: Option<RunKey>,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let list = self.automations.list.open.as_ref()?;
        let count = runs.len();
        let rows = uniform_list(
            "automation-run-list",
            count,
            cx.processor(move |this, range: Range<usize>, _, cx| {
                if range.end >= count
                    && this.automations.list.more
                    && let Some(list) = &mut this.automations.list.open
                    && !list.at_end
                {
                    list.at_end = true;
                    cx.notify();
                }
                let now = sidebar::now_ms();
                let runs = this.known_runs(id);
                range
                    .filter_map(|at| this.run_line(id, runs.get(at)?, shown, now, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&list.scroll)
        .w_full()
        .h(style::r(ROW * LISTED.min(count as f32)));
        let unknown = self.unknown_runs(id);
        let away = self.automations_offline(cx).filter(|o| o.server);
        let missing = away.filter(|_| unknown > 0).map(|_| {
            let runs = plural(unknown as usize, "other run", "other runs");
            let show = if unknown == 1 { "shows" } else { "show" };
            let machine = self.machine(cx);
            div()
                .px(style::space::S8)
                .py(style::space::S4)
                .ty(style::ty::CAPTION)
                .text_color(style::faint())
                .child(SharedString::from(format!(
                    "{runs} {show} once {machine} is connected again"
                )))
        });
        let panel = div()
            .debug_selector(|| "automation-run-list".into())
            .relative()
            .children(crate::dev_control::maybe_target(|| "automation-run-list"))
            .track_focus(&list.focus)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                if e.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.close_run_list(cx);
                }
            }))
            .on_mouse_down_out(cx.listener(|this, press, _, cx| {
                chasm_ui::menu::note_press_closed(&LIST, press, cx);
                this.close_run_list(cx)
            }))
            .occlude()
            .w(style::r(520.))
            .p(style::space::S4)
            .rounded(style::radius::R8)
            .border_1()
            .border_color(style::border())
            .bg(style::panel())
            .floats()
            .child(rows)
            .children(missing)
            .child(chasm_ui::scroll_edges::scroll_edges(
                "automation-run-list-edges",
                &list.scroll,
            ));
        let below = div().absolute().left_0().bottom_0().child(
            deferred(
                anchored()
                    .snap_to_window_with_margin(px(8.))
                    .child(div().pt(style::space::S4).child(panel)),
            )
            .with_priority(1),
        );
        Some(below.into_any_element())
    }

    /// The line of `run` in the list.
    fn run_line(
        &self,
        id: AutomationKey,
        run: &AutomationRunRow,
        shown: Option<RunKey>,
        now: i64,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let key = RunKey::of(&run.id)?;
        let asks = self.run_asks(run);
        let look = Look::of(run);
        let unopened = look == Look::Finding && !run.seen;
        let (glyph, color) = match look {
            _ if asks => sidebar::agent_glyph(run.session.and_then(|s| self.model.agent(s))),
            Look::Finding if run.seen => (Icon::Dot, style::muted()),
            look => look.glyph(),
        };
        let gone =
            run.outcome.is_some() && run.session.is_some_and(|s| self.all.agent(s).is_none());
        let what = match words::result(run) {
            Some(_) if asks => format!("Waiting for you: {}", self.run_words(run)),
            _ => self.run_words(run),
        };
        let to_merge = (run.waits && run.left.is_some()).then(|| {
            let lines = words::changed(run, &self.model);
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(style::space::S4)
                .ty(style::ty::CAPTION)
                .text_color(style::wait())
                .children(lines.map(|lines| {
                    sidebar::stats::numbers(&lines, false, style::ty::CAPTION, sidebar::Tone::LIVE)
                }))
                .child("to merge")
        });
        let notes = [
            run.late.map(|_| "Ran late".to_owned()),
            gone.then(|| "Chat deleted".to_owned()),
        ];
        let target = format!("automation-run-{}", run.n);
        let line = div()
            .id(SharedString::from(target.clone()))
            .debug_selector({
                let target = target.clone();
                move || target.clone()
            })
            .relative()
            .children(crate::dev_control::maybe_target(|| target))
            .h(style::r(ROW))
            .w_full()
            .px(style::space::S8)
            .flex()
            .items_center()
            .gap(style::space::S8)
            .rounded(style::radius::R5)
            .cursor_pointer()
            .hover(|s| s.bg(style::hover()))
            .when(shown == Some(key), |d| d.bg(style::sel()))
            .ty(style::ty::LABEL)
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.show_run(id, key, cx);
            }))
            .child(
                div()
                    .flex_none()
                    .w(style::r(118.))
                    .whitespace_nowrap()
                    .text_color(style::muted())
                    .child(SharedString::from(words::when_title(
                        run.due_ms.unwrap_or(run.begun_ms),
                        now,
                    ))),
            )
            .child(status_icon(glyph, style::icon::I13, color))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(match look {
                        _ if asks => style::wait(),
                        Look::Failed => style::fail(),
                        Look::Quiet | Look::Stopped => style::muted(),
                        Look::Finding | Look::Going => style::text(),
                    })
                    .when(unopened, |d| {
                        d.font_weight(FontWeight::SEMIBOLD)
                            .text_color(style::strong())
                    })
                    .child(SharedString::from(what)),
            )
            .children(to_merge)
            .children(notes.into_iter().flatten().map(|note| {
                div()
                    .flex_none()
                    .ty(style::ty::CAPTION)
                    .text_color(style::faint())
                    .child(note)
            }));
        Some(line.into_any_element())
    }

    /// The buttons to the run before the one `shown` and the one after.
    pub(super) fn run_steps(&self, id: AutomationKey, shown: RunKey, cx: &Context<Self>) -> Div {
        let runs = self.known_runs(id);
        let at = runs.iter().position(|r| RunKey::of(&r.id) == Some(shown));
        let key = |at: usize| RunKey::of(&runs.get(at)?.id);
        let steps = [
            (
                "automation-before",
                Icon::ChevronLeft,
                "The run before",
                at.and_then(|at| key(at + 1)),
            ),
            (
                "automation-after",
                Icon::ChevronRight,
                "The run after",
                at.and_then(|at| key(at.checked_sub(1)?)),
            ),
        ];
        div()
            .flex_none()
            .flex()
            .children(steps.map(|(name, glyph, tip, to)| {
                ui::icon_button(name, glyph, to.is_some())
                    .when_some(to, |b, to| {
                        b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.show_run(id, to, cx);
                        }))
                    })
                    .tooltip_beside(move |_, cx| crate::tooltip::text(tip, cx))
            }))
    }

    /// What stands in the place of a run before the first: the prompt that
    /// each starts with.
    pub(super) fn automation_prompt(&self, id: AutomationKey) -> AnyElement {
        let runs = &self.automations.list;
        let prompt = runs.prompt.clone().filter(|_| runs.of == Some(id));
        div()
            .id("automation-prompt")
            .debug_selector(|| "automation-prompt".into())
            .relative()
            .children(crate::dev_control::maybe_target(|| "automation-prompt"))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(style::column::GUTTER)
            .py(style::space::S20)
            .children(prompt.map(|prompt| {
                div()
                    .w_full()
                    .max_w(style::column::MAX_WIDTH)
                    .mx_auto()
                    .flex()
                    .flex_col()
                    .gap(style::space::S10)
                    .child(
                        div()
                            .ty(style::ty::LABEL)
                            .text_color(style::muted())
                            .child("Each run starts a new agent with this prompt:"),
                    )
                    .child(
                        crate::chat::prompt_bubble(crate::chat::Bubble::Chasm)
                            .max_w_full()
                            .rounded(px(12.))
                            .child(chasm_markup_view::render(
                                &prompt,
                                &style::prompt_markup(1.),
                                "automation-prompt-text",
                                None,
                            )),
                    )
            }))
            .into_any_element()
    }
}
