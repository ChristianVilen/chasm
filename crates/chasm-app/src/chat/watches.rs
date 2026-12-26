//! Watches in the chat: the card of each that runs, which says what it
//! checks and how often, and the header's count of them, with the popover
//! that shows how each is doing. Both pause, resume or stop it.
//!
//! `Live` lists the session's watches but not their specs, and isn't
//! republished for each check: a card fetches its watch's detail
//! ([`FetchReq::Watch`]) once, as what a watch checks never changes, and
//! the popover each time it shows, so routine checks change nothing else.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use chasm_model::{Harness, ModelOption, short_paths};
use chasm_protocol::{
    Action, FetchBody, FetchReq, LiveSnapshot, Repeat, WatchDetail, WatchEnd, WatchId,
    WatchLifetime, WatchModel, WatchPause, WatchProposal, WatchRun, WatchRunOutcome, WatchSource,
    WatchSpec, WatchStage, WatchState, WatchSummary, WatchTrigger,
};
use chasm_ui::menu::anchored_menu;
use chasm_ui::tip::Beside as _;
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, FontWeight, SharedString, Task, WeakEntity, div,
    prelude::*,
};

use super::ChatView;
use super::findings::runs;
use super::heartbeats::{button, clock, until};
use super::rows::{centered, column};
use super::ui::{self, Tone};
use crate::actions::Busy;
use crate::icons::{Icon, icon};
use crate::style;
use crate::style::Typed as _;

/// The checks the popover lists of each watch.
const SHOWN_RUNS: usize = 5;

/// How often the open popover's times are brought up to date.
const MENU_TICK: Duration = Duration::from_secs(5);

/// What the chat holds of its watches beyond `Live`.
#[derive(Default)]
pub(super) struct Watches {
    /// The latest detail fetched of each watch.
    details: HashMap<WatchId, WatchDetail>,
    /// The watches whose detail is on its way, and whether it is to be
    /// asked for again then, as the watch changed since.
    asking: HashMap<WatchId, bool>,
    /// The watches whose latest fetch failed.
    failed: HashSet<WatchId>,
    /// The popover is open.
    pub(super) menu: bool,
    /// The pointer is on the header's mark, which toggles the popover.
    pub(super) mark_hovered: bool,
    /// The watch the popover opens for once the chat lists it running.
    menu_wanted: Option<WatchId>,
    /// While the popover is open, keeps its times current.
    ticking: Option<Task<()>>,
}

impl Watches {
    /// How far the spec a card shows of `watch` is, which its row's version
    /// follows.
    pub(super) fn loaded(&self, watch: &WatchId) -> Loaded {
        if self.details.contains_key(watch) {
            Loaded::Yes
        } else if self.failed.contains(watch) {
            Loaded::Failed
        } else {
            Loaded::Not
        }
    }

    /// Whether `watch`'s detail, as last fetched, has a check running.
    fn checking(&self, watch: &WatchId) -> bool {
        (self.details.get(watch).and_then(|d| d.runs.first())).is_some_and(|r| r.outcome.is_none())
    }

    /// Whether the popover's word on `watch` may be out of date at `now`:
    /// a check of it is due or running.
    fn pending(&self, watch: &WatchSummary, now: i64) -> bool {
        let times = self.details.get(&watch.id).map_or(watch, |d| &d.summary);
        self.checking(&watch.id)
            || matches!(watch.state, WatchState::Active {})
                && times.next_ms.is_some_and(|next| next <= now)
    }

    /// The spec of `watch`, once fetched.
    fn spec_of(&self, watch: &WatchId) -> Option<&WatchSpec> {
        self.details.get(watch).map(|d| &d.spec)
    }
}

/// How far a watch's spec is.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum Loaded {
    Not,
    Yes,
    Failed,
}

/// The session's watches that run, active or paused, by when they were
/// made.
pub(super) fn running(watches: &[WatchSummary]) -> Vec<&WatchSummary> {
    let mut running: Vec<_> = watches.iter().filter(|w| runs(w)).collect();
    running.sort_by_key(|w| w.created_ms);
    running
}

/// "1 day", "15 minutes", "90 seconds", "1.5 seconds".
fn duration_words(ms: u64) -> String {
    if !ms.is_multiple_of(1000) {
        return format!("{} seconds", ms as f64 / 1000.);
    }
    let (n, unit) = match ms / 1000 {
        s if s >= 86_400 && s % 86_400 == 0 => (s / 86_400, "day"),
        s if s >= 3600 && s % 3600 == 0 => (s / 3600, "hour"),
        s if s >= 60 && s % 60 == 0 => (s / 60, "minute"),
        s => (s, "second"),
    };
    match n {
        1 => format!("1 {unit}"),
        n => format!("{n} {unit}s"),
    }
}

/// `model` as the composer names it: "Haiku 5.5" for Claude's `haiku`,
/// or its listed name among `options`, its harness's models.
pub(crate) fn model_name(model: &WatchModel, options: &[ModelOption]) -> String {
    crate::subagents::model_name_in(&model.model, model.harness, options)
}

/// What a check of a watch with `trigger` reports: of a `judged` watch,
/// only the items its rule matches.
pub(crate) fn reports_text(trigger: WatchTrigger, judged: bool) -> &'static str {
    match (trigger, judged) {
        (WatchTrigger::New {}, true) => "New items that match",
        (WatchTrigger::New {}, false) => "New items",
        (WatchTrigger::FirstQualifying {}, true) => "Each matching item once, current ones too",
        (WatchTrigger::FirstQualifying {}, false) => "Each item once, current ones too",
        (WatchTrigger::Crossing {}, _) => "Items that start to match",
        (WatchTrigger::Changed {}, true) => "Changes to items that match",
        (WatchTrigger::Changed {}, false) => "Changes to items",
    }
}

/// When a watch of `proposal` ends by itself, if it does: "After its first
/// report, 20 checks or 7 days".
pub(crate) fn ends_text(proposal: &WatchProposal) -> Option<String> {
    let mut after: Vec<String> = Vec::new();
    if proposal.lifetime == (WatchLifetime::Once {}) {
        after.push("its first report".into());
    }
    if let Some(max) = proposal.max_runs {
        after.push(crate::fmt::plural(max as usize, "check", "checks"));
    }
    if let Some(ms) = proposal.expires_in_ms {
        after.push(duration_words(ms));
    }
    let (last, rest) = after.split_last()?;
    Some(match rest {
        [] => format!("After {last}"),
        rest => format!("After {} or {last}", rest.join(", ")),
    })
}

fn stage_text(stage: WatchStage) -> &'static str {
    match stage {
        WatchStage::Lookup {} => "running a source",
        WatchStage::Parse {} => "reading a source's output",
        WatchStage::Model {} => "running the checking model",
        WatchStage::Validate {} => "checking the model's reply",
        WatchStage::Commit {} => "recording the result",
    }
}

/// Why a watch is paused, short enough for a row: the reason first,
/// without the details [`WatchPause::text`] adds.
pub(crate) fn pause_brief(reason: &WatchPause) -> String {
    match reason {
        WatchPause::Failures { count, .. } => format!("Paused after {count} failed checks"),
        WatchPause::Blocked { .. } => "Paused: a source is blocked".into(),
        WatchPause::ModelUnavailable { .. } => "Paused: the checking model isn't available".into(),
        WatchPause::Other { detail } => format!("Paused: {}", short_paths(detail)),
        WatchPause::User {} | WatchPause::Inconclusive { .. } => reason.text(),
    }
}

/// Whether a pause is a problem to look at, rather than one made by hand.
pub(crate) fn pause_warns(reason: &WatchPause) -> bool {
    !matches!(reason, WatchPause::User {})
}

/// What to do instead of Resume when chasmd would refuse it for `watch`:
/// one that expired or is out of checks can't run.
pub(crate) fn resume_blocked(watch: &WatchSummary, now: i64) -> Option<&'static str> {
    if watch.expires_ms.is_some_and(|at| at <= now) {
        Some("It has expired. Ask the agent to add it again to keep watching.")
    } else if watch.max_runs.is_some_and(|max| watch.attempts >= max) {
        Some("It has run all its checks. Ask the agent to add it again to keep watching.")
    } else {
        None
    }
}

/// When the next check is, for the popover, and how far off: "Checking
/// now" while one runs, "Due now" once its time has come.
fn next_text(next: i64, now: i64, checking: bool) -> (String, Option<String>) {
    if checking {
        return ("Checking now".into(), None);
    }
    if next <= now {
        return ("Due now".into(), None);
    }
    let left = match until(next, now) {
        left if left == "now" => "in under a minute".into(),
        left => left,
    };
    (clock(next, now), Some(left))
}

/// How a watch ended, as a sentence.
pub(crate) fn end_text(reason: &WatchEnd) -> &'static str {
    match reason {
        WatchEnd::Stopped {} => "Stopped",
        WatchEnd::Matched { .. } => "Ended with its finding",
        WatchEnd::Expired {} => "Expired",
        WatchEnd::MaxRuns {} => "Ran all its checks",
        WatchEnd::Archived {} => "Stopped when its chat was archived",
        WatchEnd::FolderGone {} => "Ended: the chat's folder is gone",
        WatchEnd::Replaced { .. } => "Replaced by a new watch",
        WatchEnd::Other { .. } => "Ended",
    }
}

/// A watch's state in a short line, as the palette's row says it.
pub(crate) fn state_brief(state: &WatchState) -> String {
    match state {
        WatchState::Paused { reason, .. } => pause_brief(reason),
        state => state_text(state),
    }
}

/// What the palette says of `watch`: its state in brief, in full for its
/// details and tooltip, and whether it warns.
pub(crate) fn palette_state(watch: &WatchSummary, now: i64) -> (String, String, bool) {
    match &watch.state {
        WatchState::Active {} => {
            let every = watch.repeat.words();
            let mut detail = format!("Active, {}", chasm_protocol::lower_first(&every));
            if let Some(next) = watch
                .next_ms
                .filter(|_| matches!(watch.repeat, Repeat::Cron { .. }))
            {
                detail += &format!(", next {}", clock(next, now));
            }
            (every, detail, false)
        }
        WatchState::Paused { reason, .. } => {
            (pause_brief(reason), reason.text(), pause_warns(reason))
        }
        state => (state_brief(state), state_text(state), false),
    }
}

/// A watch's state in a word or a sentence: what the popover and the
/// palette's details say of it.
pub(crate) fn state_text(state: &WatchState) -> String {
    match state {
        WatchState::Active {} => "Active".into(),
        WatchState::Paused { reason, .. } => reason.text(),
        WatchState::Ended { reason, .. } => end_text(reason).into(),
    }
}

/// How a check went, and beside it how many results it read.
pub(crate) fn outcome_text(run: &WatchRun) -> (String, Option<String>) {
    let Some(outcome) = &run.outcome else {
        return ("Checking…".into(), None);
    };
    let results = |n: u32| Some(crate::fmt::plural(n as usize, "result", "results"));
    match outcome {
        WatchRunOutcome::Ok {
            records,
            alerts: 0,
            baseline: true,
            ..
        } => ("Starting point".into(), results(*records)),
        WatchRunOutcome::Ok {
            records, alerts: 0, ..
        } => ("Nothing to report".into(), results(*records)),
        WatchRunOutcome::Ok {
            records, alerts, ..
        } => (format!("{alerts} reported"), results(*records)),
        WatchRunOutcome::Inconclusive { records, unknown } => {
            (format!("{unknown} uncertain"), results(*records))
        }
        WatchRunOutcome::Blocked { reason } => (format!("Blocked: {reason}"), None),
        WatchRunOutcome::Failed { stage, reason } => {
            (format!("Failed {}: {reason}", stage_text(*stage)), None)
        }
        WatchRunOutcome::TimedOut { stage } => (format!("Timed out {}", stage_text(*stage)), None),
        WatchRunOutcome::Cancelled {} => ("Cancelled".into(), None),
        WatchRunOutcome::Interrupted {} => ("Interrupted: chasmd stopped".into(), None),
    }
}

/// Whether a check went wrong, which its line's tone says.
fn outcome_failed(run: &WatchRun) -> bool {
    matches!(
        run.outcome,
        Some(
            WatchRunOutcome::Blocked { .. }
                | WatchRunOutcome::Failed { .. }
                | WatchRunOutcome::TimedOut { .. }
        )
    )
}

/// `source`'s command, as a shell would take it.
pub(crate) fn command_line(source: &WatchSource) -> String {
    (source.argv.iter())
        .map(|arg| shell_word(arg))
        .collect::<Vec<_>>()
        .join(" ")
}

/// A character that shows as something else or nothing: a control, or
/// a bidirectional or invisible format character.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}')
}

/// `arg` as a shell would need it written, to show it unambiguously:
/// characters that would hide escaped as `$'\u…'`.
fn shell_word(arg: &str) -> String {
    let plain = !arg.is_empty()
        && arg.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | ':' | '=' | ',' | '@')
        });
    if plain {
        return arg.to_owned();
    }
    if !arg.chars().any(hidden) {
        return format!("'{}'", arg.replace('\'', r"'\''"));
    }
    let mut word = String::from("$'");
    for c in arg.chars() {
        match c {
            '\'' => word.push_str(r"\'"),
            '\\' => word.push_str(r"\\"),
            c if hidden(c) => word.push_str(&format!("\\u{:04x}", c as u32)),
            c => word.push(c),
        }
    }
    word.push('\'');
    word
}

fn line(text: impl Into<SharedString>) -> Div {
    div()
        .ty(style::ty::CAPTION)
        .text_color(style::text2())
        .child(text.into())
}

pub(super) fn warning(text: impl Into<SharedString>, tone: gpui::Rgba) -> Div {
    marked(Icon::Warn, text, tone)
}

/// `text` after `mark`, both in `tone`.
fn marked(mark: Icon, text: impl Into<SharedString>, tone: gpui::Rgba) -> Div {
    div()
        .flex()
        .items_start()
        .gap(style::space::S6)
        .ty(style::ty::CAPTION)
        .text_color(tone)
        .child(
            div()
                .flex_none()
                .mt(style::r(2.))
                .child(icon(mark, style::icon::I12).text_color(tone)),
        )
        .child(div().min_w_0().child(text.into()))
}

/// The text role of a watch card's body.
const CARD: style::ty::Type = style::ty::LABEL;

/// The text role of a watch's facts in its popover.
const POPOVER: style::ty::Type = style::ty::CAPTION;

/// The width of the label column of a group of facts.
const LABEL_W: f32 = 60.;

/// A fact's row: `label` in a narrow column, its `value` wrapping beside
/// it in the text style of what holds the row. Both share that role, so
/// their first lines share a baseline when their tops line up.
fn fact(label: &'static str, value: impl IntoElement) -> Div {
    div()
        .flex()
        .items_start()
        .gap(style::space::S8)
        .child(
            div()
                .flex_none()
                .w(style::r(LABEL_W))
                .text_color(style::faint())
                .child(label),
        )
        .child(div().flex_1().min_w_0().child(value))
}

/// A fact's `value` with a quieter `note` after it, on the baseline of
/// `base`, the text role of what holds the row.
fn noted(
    value: impl Into<SharedString>,
    note: Option<String>,
    base: style::ty::Type,
    cx: &App,
) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(style::space::S8)
        .child(value.into())
        .children(note.map(|note| {
            div()
                .ty_beside(style::ty::CAPTION, base, cx)
                .text_color(style::faint())
                .child(note)
        }))
}

/// A heading over a group of rows.
fn heading(text: &'static str) -> Div {
    div()
        .ty(style::ty::CAPTION)
        .text_color(style::faint())
        .child(text.to_uppercase())
}

/// Source `at` of the card of the watch `key`: its command, and what a scan
/// of it covers.
fn source_block(key: &str, at: usize, source: &WatchSource) -> Div {
    let selector = format!("watch-card-{key}-command-{at}");
    div()
        .flex()
        .flex_col()
        .gap(style::r(3.))
        .child(
            div()
                .px(style::space::S8)
                .py(style::space::S4)
                .rounded(style::radius::R5)
                .bg(style::panel2())
                .ty(style::ty::CODE)
                .text_color(style::strong())
                .debug_selector(move || selector.clone())
                .child(command_line(source)),
        )
        .child(line(format!("Covers {}", source.coverage.trim())))
}

impl ChatView {
    /// The models a watch of `harness` names by their listed names: this
    /// chat's agent's, when it is of that harness.
    fn watch_models<'a>(&self, harness: Harness, cx: &'a App) -> &'a [ModelOption] {
        (self.live_ref(cx))
            .filter(|_| self.harness() == harness && !self.harness_pending())
            .map_or(&[], LiveSnapshot::models)
    }

    /// The session's watches the live snapshot lists.
    pub(super) fn watch_list<'a>(&self, cx: &'a App) -> &'a [WatchSummary] {
        self.live_ref(cx).map_or(&[], |l| l.watches.as_slice())
    }

    /// Asks for `watch`'s detail unless it is held. With `fresh` it is
    /// asked for again even then, for the popover's times and checks, and
    /// once more after a reply on its way, which may be from before what
    /// changed.
    pub(super) fn want_watch(&mut self, watch: &WatchId, fresh: bool, cx: &mut Context<Self>) {
        if let Some(again) = self.watches.asking.get_mut(watch) {
            *again |= fresh;
            return;
        }
        if !fresh && self.watches.details.contains_key(watch) {
            return;
        }
        self.watches.asking.insert(watch.clone(), false);
        let id = watch.clone();
        let what = FetchReq::Watch {
            session: self.session,
            watch: id.clone(),
        };
        let me = cx.entity().downgrade();
        self.hub.update(cx, |hub, _| {
            hub.fetch_then(what, me, move |chat, _, body, cx| {
                let again = chat.watches.asking.remove(&id).unwrap_or(false);
                match body {
                    Ok(FetchBody::Watch { watch }) if watch.summary.id == id => {
                        chat.watches.failed.remove(&id);
                        chat.watches.details.insert(id.clone(), *watch);
                    }
                    _ => {
                        chat.watches.failed.insert(id.clone());
                    }
                }
                if again && (chat.watch_list(cx).iter()).any(|w| w.id == id && runs(w)) {
                    chat.want_watch(&id, true, cx);
                }
                chat.invalidate(cx);
            })
        });
    }

    /// Follows a change to the session's watches: forgets those gone, asks
    /// for the spec of each that runs, and for the popover, while open, how
    /// each is doing now, closing it once none runs.
    pub(super) fn watches_changed(&mut self, cx: &mut Context<Self>) {
        let listed = self.watch_list(cx).to_vec();
        (self.watches.details).retain(|id, _| listed.iter().any(|w| &w.id == id));
        let running = running(&listed);
        // Listed, the watch wanted opens the popover if it runs.
        if let Some(wanted) = self.watches.menu_wanted.take()
            && running.iter().any(|w| w.id == wanted)
        {
            self.watches.menu = true;
            self.heartbeat_menu = false;
            self.tick_watch_menu(cx);
        }
        self.watches.menu &= !running.is_empty();
        for watch in running {
            self.want_watch(&watch.id, self.watches.menu, cx);
        }
    }

    /// Acts on `watch` unless an action about it is on its way.
    fn act_on_watch(&mut self, watch: &WatchId, action: Action, cx: &mut Context<Self>) {
        let busy = Busy::Watch(self.session, watch.clone());
        self.actions.update(cx, |a, cx| a.act(busy, action, cx));
    }

    /// Whether the chat can act on `watch` now.
    fn can_act_on(&self, watch: &WatchId, cx: &App) -> bool {
        self.mode == crate::chat::Mode::Active
            && self.hub.read(cx).state().can_act()
            && !(self.actions.read(cx)).is_busy(&Busy::Watch(self.session, watch.clone()))
    }

    /// The card of the watch `id`, which runs: what it checks, how often and
    /// with which model, why it is paused if it is, and Pause or Resume and
    /// Stop.
    pub(super) fn watch_card(&self, id: &WatchId, cx: &mut Context<Self>) -> AnyElement {
        let Some(watch) = (self.watch_list(cx).iter()).find(|w| &w.id == id) else {
            return div().into_any_element();
        };
        let key = id.0.clone();
        let paused = match &watch.state {
            WatchState::Paused { reason, .. } => Some(reason),
            _ => None,
        };
        // As the header's mark for it.
        let tone = match paused {
            Some(reason) if pause_warns(reason) => style::wait(),
            Some(_) => style::muted(),
            None => style::accent(),
        };
        let head = ui::card_head(Icon::Search, tone)
            .child(ui::card_title().child(watch.title.clone()))
            .child(
                div()
                    .flex_none()
                    .ty(style::ty::CAPTION)
                    .text_color(style::faint())
                    .child(match paused {
                        Some(_) => "Watch paused",
                        None => "Watching",
                    }),
            );
        let spec = self.watches.spec_of(id);
        let mut facts = div()
            .flex()
            .flex_col()
            .gap(style::space::S4)
            .child(fact("Checks", watch.repeat.words()))
            .child(fact(
                "Reports",
                reports_text(watch.trigger, watch.model.is_some()),
            ));
        if let Some(proposal) = spec.map(|s| &s.proposal) {
            if proposal.judged() {
                facts = facts.child(fact("Match", proposal.matches.trim().to_owned()));
            }
            facts = facts.children(ends_text(proposal).map(|ends| fact("Ends", ends)));
        }
        facts = facts.children(watch.model.as_ref().map(|m| {
            let name = model_name(m, self.watch_models(m.harness, cx));
            fact("Model", name)
        }));
        let mut body = div()
            .flex()
            .flex_col()
            .gap(style::space::S10)
            .px(style::space::S14)
            .pb(style::space::S10)
            .ty(CARD)
            .text_color(style::text())
            .child(facts);
        match spec {
            Some(spec) => {
                body = body.children(
                    (spec.proposal.sources.iter().enumerate())
                        .map(|(at, source)| source_block(&key, at, source)),
                );
                let caveats = spec.proposal.caveats.iter();
                body =
                    body.children(caveats.map(|c| marked(Icon::Info, c.clone(), style::muted())));
            }
            None => {
                let text = match self.watches.failed.contains(id) {
                    true => "Couldn't load what it runs",
                    false => "Loading what it runs…",
                };
                body = body.child(line(text).text_color(style::faint()));
            }
        }
        let no_resume = paused.and_then(|_| resume_blocked(watch, crate::sidebar::now_ms()));
        if let Some(reason) = paused.filter(|r| pause_warns(r)) {
            body = body.child(warning(reason.text(), style::wait()));
        }
        body = body.children(no_resume.map(line));
        let enabled = self.can_act_on(id, cx);
        let session = self.session;
        let control = |label: &'static str, action: Action| {
            let watch = id.clone();
            let selector = format!("watch-card-{key}-{}", label.to_lowercase());
            let target = selector.clone();
            ui::button(selector.clone(), label, Tone::Secondary, enabled)
                .relative()
                .children(crate::dev_control::maybe_target(move || target.clone()))
                .debug_selector(move || selector.clone())
                .when(enabled, |b| {
                    b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.act_on_watch(&watch, action.clone(), cx);
                    }))
                })
        };
        let watch = id.clone();
        let toggle = match paused {
            None => Some(control("Pause", Action::PauseWatch { session, watch })),
            Some(_) if no_resume.is_some() => None,
            Some(_) => Some(control("Resume", Action::ResumeWatch { session, watch })),
        };
        let watch = id.clone();
        let foot = ui::card_foot(true)
            .child(div().flex_1())
            .children(toggle)
            .child(control("Stop", Action::StopWatch { session, watch }));
        let card = ui::card(tone)
            .debug_selector(move || format!("watch-card-{key}"))
            .child(head)
            .child(body)
            .child(foot);
        centered(column().child(card)).into_any_element()
    }

    /// The header's mark: how many watches run for this chat, which
    /// opens the popover that shows them.
    pub(crate) fn watch_mark(&self, me: WeakEntity<Self>, cx: &App) -> Option<AnyElement> {
        let running = running(self.watch_list(cx));
        if running.is_empty() {
            return None;
        }
        let paused = (running.iter())
            .filter(|w| matches!(w.state, WatchState::Paused { .. }))
            .count();
        let warns = (running.iter())
            .any(|w| matches!(&w.state, WatchState::Paused { reason, .. } if pause_warns(reason)));
        // A pause made by hand needs nothing done: neutral, unless all run.
        let tone = if warns {
            style::wait()
        } else if paused == running.len() {
            style::muted()
        } else {
            style::accent()
        };
        let tip = match (running.len(), paused) {
            (1, 0) => "A watch checks for this chat".to_owned(),
            (n, 0) => format!("{n} watches check for this chat"),
            (1, _) => "This chat's watch is paused".to_owned(),
            (n, p) => format!("{n} watches check for this chat, {p} paused"),
        };
        let hovered = me.clone();
        Some(
            div()
                .id(SharedString::from(format!(
                    "header-watches-{}",
                    self.session
                )))
                .debug_selector({
                    let session = self.session;
                    move || format!("header-watches-{session}")
                })
                .relative()
                .children(crate::dev_control::maybe_target({
                    let session = self.session;
                    move || format!("header-watches-{session}")
                }))
                .flex_none()
                .flex()
                .items_center()
                .gap(style::space::S4)
                .h(style::height::H18)
                .px(style::space::S6)
                .mx(-style::space::S4)
                .rounded(style::radius::R4)
                .ty(style::ty::LABEL)
                .text_color(tone)
                .cursor_pointer()
                .hover(|s| s.bg(style::hover()))
                .on_hover(move |hovered_now, _, cx| {
                    hovered
                        .update(cx, |this, _| this.watches.mark_hovered = *hovered_now)
                        .ok();
                })
                .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
                .on_click(move |_, _, cx| {
                    me.update(cx, |this, cx| this.toggle_watch_menu(cx)).ok();
                })
                .child(icon(Icon::Search, style::icon::I12).text_color(tone))
                .child(SharedString::from(running.len().to_string()))
                .into_any_element(),
        )
    }

    /// Opens or closes the popover; opened, it fetches how each watch is
    /// doing now.
    pub(crate) fn toggle_watch_menu(&mut self, cx: &mut Context<Self>) {
        let open = !self.watches.menu;
        self.set_watch_menu(open, cx);
    }

    /// Opens or closes the popover, closing the heartbeats' for it.
    /// Opens the popover now if the chat lists `watch` running, else
    /// once the chat lists its watches if it is among them.
    pub(crate) fn open_watch_menu(&mut self, watch: &WatchId, cx: &mut Context<Self>) {
        let listed = self.watch_list(cx);
        if listed.is_empty() {
            self.watches.menu_wanted = Some(watch.clone());
        } else if (listed.iter()).any(|w| &w.id == watch && runs(w)) {
            self.set_watch_menu(true, cx);
        }
    }

    pub(crate) fn set_watch_menu(&mut self, open: bool, cx: &mut Context<Self>) {
        self.watches.menu = open;
        if open {
            self.heartbeat_menu = false;
            let running: Vec<_> = (running(self.watch_list(cx)).into_iter())
                .map(|w| w.id.clone())
                .collect();
            for watch in &running {
                self.want_watch(watch, true, cx);
            }
            self.tick_watch_menu(cx);
        }
        cx.notify();
    }

    /// While the popover is open, draws its times again every few seconds
    /// and asks again how each watch that is due or being checked is
    /// doing: chasmd lists a watch again when its check ends, not when it
    /// starts.
    fn tick_watch_menu(&mut self, cx: &mut Context<Self>) {
        if self.watches.ticking.is_some() {
            return;
        }
        self.watches.ticking = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(MENU_TICK).await;
                let open = this.update(cx, |chat, cx| {
                    if !chat.watches.menu {
                        chat.watches.ticking = None;
                        return false;
                    }
                    let now = crate::sidebar::now_ms();
                    let pending: Vec<_> = (running(chat.watch_list(cx)).into_iter())
                        .filter(|w| chat.watches.pending(w, now))
                        .map(|w| w.id.clone())
                        .collect();
                    for watch in &pending {
                        chat.want_watch(watch, true, cx);
                    }
                    cx.notify();
                    true
                });
                if !matches!(open, Ok(true)) {
                    break;
                }
            }
        }));
    }

    /// The popover under the header's watch mark, while it is open: each
    /// watch that runs with its brief, model and schedule, its recent
    /// checks, and Pause or Resume and Stop.
    pub(crate) fn watch_popover(&self, me: WeakEntity<Self>, cx: &App) -> Option<AnyElement> {
        if !self.watches.menu {
            return None;
        }
        let now = crate::sidebar::now_ms();
        let running = running(self.watch_list(cx));
        if running.is_empty() {
            return None;
        }
        let mut rows: Vec<AnyElement> = Vec::new();
        for (n, watch) in running.iter().enumerate() {
            if n > 0 {
                rows.push(
                    div()
                        .h(style::border::HAIRLINE)
                        .my(style::r(4.))
                        .bg(style::border())
                        .into_any_element(),
                );
            }
            rows.push(self.watch_status(watch, now, me.clone(), cx));
        }
        let dismiss = me.clone();
        let panel = chasm_ui::menu::panel()
            .id(SharedString::from(format!(
                "watch-popover-{}",
                self.session
            )))
            .debug_selector({
                let session = self.session;
                move || format!("watch-popover-{session}")
            })
            .w(style::r(380.))
            // The header it opens from doesn't wrap; its brief does.
            .whitespace_normal()
            .max_h(
                style::r(420.)
                    .to_pixels(chasm_ui::theme::rem(cx))
                    .min(self.room),
            )
            .p_0()
            // A press on the mark toggles the popover instead.
            .on_mouse_down_out(move |_, _, cx| {
                dismiss
                    .update(cx, |this, cx| {
                        if !this.watches.mark_hovered {
                            this.watches.menu = false;
                            cx.notify();
                        }
                    })
                    .ok();
            })
            .child(
                chasm_ui::scroll_edges::shaded(
                    div()
                        .id("watch-rows")
                        .w_full()
                        .flex()
                        .flex_col()
                        .min_h_0()
                        .p(style::r(4.))
                        .overflow_y_scroll()
                        .children(rows),
                )
                .rounded(style::radius::R8),
            );
        Some(
            anchored_menu(panel)
                .offset_y(style::r(4.))
                .into_any_element(),
        )
    }

    /// One watch in the popover.
    fn watch_status(
        &self,
        watch: &WatchSummary,
        now: i64,
        me: WeakEntity<Self>,
        cx: &App,
    ) -> AnyElement {
        let key = watch.id.0.clone();
        let detail = self.watches.details.get(&watch.id);
        // The detail fetched is newer than `Live` for its times and
        // counts, and `Live` newer for its state.
        let times = detail.map_or(watch, |d| &d.summary);
        let paused = matches!(watch.state, WatchState::Paused { .. });
        let no_resume = paused.then(|| resume_blocked(times, now)).flatten();
        let enabled = self.can_act_on(&watch.id, cx);
        let control = |label: &'static str, tip: &'static str, action: Action| {
            let me = me.clone();
            let watch = watch.id.clone();
            let id = format!("watch-{}-{key}", label.to_lowercase());
            button(SharedString::from(id.clone()), label)
                .debug_selector(move || id.clone())
                .when(!enabled, |b| b.opacity(0.5).cursor_default())
                .tooltip_beside(move |_, cx| crate::tooltip::text(tip, cx))
                .when(enabled, |b| {
                    b.on_click(move |_, _, cx| {
                        let action = action.clone();
                        me.update(cx, |this, cx| this.act_on_watch(&watch, action, cx))
                            .ok();
                    })
                })
        };
        let (session, id) = (self.session, watch.id.clone());
        let toggle = if no_resume.is_some() {
            None
        } else if paused {
            Some(control(
                "Resume",
                "Checks again now, keeping what it remembers",
                Action::ResumeWatch {
                    session,
                    watch: id.clone(),
                },
            ))
        } else {
            Some(control(
                "Pause",
                "Stops checking until resumed; a running check is cancelled",
                Action::PauseWatch {
                    session,
                    watch: id.clone(),
                },
            ))
        };
        let stop = control(
            "Stop",
            "Ends the watch for good",
            Action::StopWatch { session, watch: id },
        );
        let top = div()
            .flex()
            .items_center()
            .gap(style::space::S8)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .ty(style::ty::UI)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(style::strong())
                    .child(watch.title.clone()),
            )
            .children(toggle)
            .child(stop);
        let mut rest = Vec::new();
        if let WatchState::Paused { reason, since_ms } = &watch.state {
            let mark = match pause_warns(reason) {
                true => warning(reason.text(), style::wait()),
                false => marked(Icon::Pause, reason.text(), style::text2()),
            };
            rest.push(
                div()
                    .flex()
                    .items_start()
                    .gap(style::space::S8)
                    .child(mark.flex_1().min_w_0())
                    .child(
                        div()
                            .flex_none()
                            .ty(style::ty::CAPTION)
                            .text_color(style::faint())
                            .child(format!("since {}", clock(*since_ms, now))),
                    ),
            );
        }
        if let Some(why) = no_resume {
            rest.push(line(why).text_color(style::text()).debug_selector({
                let key = key.clone();
                move || format!("watch-no-resume-{key}")
            }));
        }
        let mut facts = div()
            .flex()
            .flex_col()
            .gap(style::r(2.))
            .py(style::r(2.))
            .ty(POPOVER)
            .text_color(style::text());
        if !paused && let Some(next) = times.next_ms {
            let (when, left) = next_text(next, now, self.watches.checking(&watch.id));
            facts = facts.child(fact("Next", noted(when, left, POPOVER, cx)));
        }
        let judged = watch.model.is_some();
        facts = facts.child(fact("Reports", reports_text(watch.trigger, judged)));
        let matches = detail
            .map(|d| d.spec.proposal.matches.clone())
            .filter(|m| !m.is_empty());
        facts = facts.children(matches.map(|m| fact("Match", m)));
        let done = match (times.attempts, watch.max_runs) {
            (0, None) => None,
            (n, None) => Some(format!("{n} so far")),
            (n, Some(max)) => Some(format!("{n} of {max}")),
        };
        facts = facts.child(fact(
            "Checks",
            noted(watch.repeat.words(), done, POPOVER, cx),
        ));
        let name = watch.model.as_ref().map_or_else(
            || "None".to_owned(),
            |m| model_name(m, self.watch_models(m.harness, cx)),
        );
        facts = facts.child(fact("Model", name));
        if watch.lifetime == (WatchLifetime::Once {}) {
            facts = facts.child(fact("Ends", "After its first report"));
        }
        // While checks fail, when one last worked.
        if times.failures > 0 {
            let ok = (times.last_ok_ms).map_or_else(|| "Never".to_owned(), |ms| clock(ms, now));
            facts = facts.child(fact("Last OK", ok));
        }
        if let Some(at) = watch.expires_ms {
            facts = facts.child(fact("Expires", clock(at, now)));
        }
        rest.push(facts);
        match detail {
            None => rest.push(line("Loading its checks…").text_color(style::faint())),
            Some(d) if d.runs.is_empty() => {
                rest.push(line("No check yet").text_color(style::faint()));
            }
            Some(d) => {
                rest.push(heading("Recent checks").pt(style::r(2.)));
                for run in d.runs.iter().take(SHOWN_RUNS) {
                    let tone = if outcome_failed(run) {
                        style::fail()
                    } else {
                        style::text2()
                    };
                    let (outcome, results) = outcome_text(run);
                    rest.push(
                        div()
                            .flex()
                            .items_start()
                            .gap(style::space::S8)
                            .ty(style::ty::CAPTION)
                            .text_color(style::faint())
                            .child(
                                div()
                                    .flex_none()
                                    .w(style::r(LABEL_W))
                                    .child(clock(run.started_ms, now)),
                            )
                            .child(div().flex_1().min_w_0().text_color(tone).child(outcome))
                            .children(results.map(|n| div().flex_none().child(n))),
                    );
                }
            }
        }
        div()
            .debug_selector(move || format!("watch-status-{key}"))
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(style::r(3.))
            .px(style::r(8.))
            .py(style::r(4.))
            .child(top)
            .children(rest)
            .into_any_element()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use chasm_protocol::{WatchKeyRule, WatchLimits, WatchProposal};

    use super::*;

    pub(crate) fn summary(id: &str, state: WatchState) -> WatchSummary {
        WatchSummary {
            id: WatchId(id.into()),
            session: crate::chat::tests::session(1),
            profile: "default".into(),
            title: format!("Crash reports {id}"),
            state,
            trigger: WatchTrigger::New {},
            lifetime: WatchLifetime::Ongoing {},
            repeat: chasm_protocol::Repeat::Every { every_ms: 900_000 },
            model: Some(WatchModel {
                harness: Harness::Claude,
                model: "haiku".into(),
            }),
            created_ms: 0,
            next_ms: None,
            last_attempt_ms: None,
            last_ok_ms: None,
            attempts: 0,
            failures: 0,
            max_runs: None,
            expires_ms: None,
            findings: 0,
            baselined: false,
        }
    }

    pub(crate) fn detail(summary: &WatchSummary) -> WatchDetail {
        WatchDetail {
            summary: summary.clone(),
            spec: WatchSpec {
                profile: "default".into(),
                proposal: WatchProposal {
                    title: summary.title.clone(),
                    brief: "Only crashes on startup. Skip duplicates.".into(),
                    matches: "The issue reports a crash".into(),
                    trigger: summary.trigger,
                    lifetime: summary.lifetime,
                    repeat: summary.repeat.clone(),
                    sources: vec![WatchSource {
                        source: "issues".into(),
                        argv: vec!["feed".into(), "search".into(), "crash on start".into()],
                        output: Default::default(),
                        records: "/data/results".into(),
                        key: WatchKeyRule::Pointer {
                            pointer: "/number".into(),
                        },
                        link: Some("/url".into()),
                        fields: vec!["/title".into(), "/state".into()],
                        coverage: "newest 30 results".into(),
                    }],
                    model: summary.model.clone(),
                    ignore: vec![],
                    seeds: vec![],
                    seeds_complete: false,
                    max_runs: None,
                    expires_in_ms: None,
                    limits: WatchLimits::default(),
                    caveats: vec![],
                },
            },
            runs: vec![],
        }
    }

    #[test]
    fn a_clock_schedule_reads_in_words_with_its_next_time() {
        let cron = Repeat::Cron {
            cron: "0 9 * * 1-5".into(),
        };
        let now = crate::sidebar::now_ms();
        let mut s = summary("w1", WatchState::Active {});
        s.repeat = cron;
        s.next_ms = Some(now + 3_600_000);
        let (status, detail, warns) = palette_state(&s, now);
        assert_eq!(status, "Weekdays at 9:00");
        assert_eq!(
            detail,
            format!(
                "Active, weekdays at 9:00, next {}",
                clock(now + 3_600_000, now)
            )
        );
        assert!(!warns);
    }

    #[test]
    fn a_command_shows_its_arguments_quoted() {
        let s = summary("w1", WatchState::Active {});
        let mut source = detail(&s).spec.proposal.sources.remove(0);
        assert_eq!(command_line(&source), "feed search 'crash on start'");
        // A path with a space reads as one word; what would hide shows.
        source.argv = vec![
            "/opt/My Tools/feed".into(),
            "a\nb".into(),
            "x\u{202E}y".into(),
        ];
        assert_eq!(
            command_line(&source),
            r"'/opt/My Tools/feed' $'a\u000ab' $'x\u202ey'"
        );
    }

    #[test]
    fn a_watch_ends_at_its_first_report_or_a_limit_or_when_stopped() {
        let s = summary("w1", WatchState::Active {});
        let mut p = detail(&s).spec.proposal;
        assert_eq!(ends_text(&p), None);
        p.max_runs = Some(20);
        assert_eq!(ends_text(&p).as_deref(), Some("After 20 checks"));
        p.expires_in_ms = Some(7 * 86_400_000);
        assert_eq!(ends_text(&p).as_deref(), Some("After 20 checks or 7 days"));
        p.lifetime = WatchLifetime::Once {};
        assert_eq!(
            ends_text(&p).as_deref(),
            Some("After its first report, 20 checks or 7 days")
        );
        p.max_runs = None;
        p.expires_in_ms = None;
        assert_eq!(ends_text(&p).as_deref(), Some("After its first report"));
    }

    #[test]
    fn pauses_read_short_with_the_reason_first() {
        let other = WatchPause::Other {
            detail: "cannot read /opt/tools/bin/feed: denied".into(),
        };
        assert_eq!(pause_brief(&other), "Paused: cannot read feed: denied");
        let blocked = WatchPause::Blocked {
            detail: "a very long sign-in page message".into(),
        };
        assert_eq!(pause_brief(&blocked), "Paused: a source is blocked");
        assert!(pause_warns(&blocked));
        assert!(!pause_warns(&WatchPause::User {}));
    }

    #[test]
    fn resume_is_withheld_where_chasmd_would_refuse_it() {
        let paused = |reason: WatchPause| {
            let state = WatchState::Paused {
                reason: reason.clone(),
                since_ms: 0,
            };
            (summary("w1", state), reason)
        };
        let blocked = |(w, _): &(WatchSummary, WatchPause)| resume_blocked(w, 1_000);
        let by_hand = paused(WatchPause::User {});
        assert!(blocked(&by_hand).is_none());
        let failures = paused(WatchPause::Failures {
            count: 3,
            last: "exit 1".into(),
        });
        assert!(blocked(&failures).is_none());
        // Nor can a watch past its end or out of checks.
        let mut expired = by_hand.clone();
        expired.0.expires_ms = Some(1_000);
        assert!(blocked(&expired).unwrap().contains("expired"));
        let mut spent = by_hand.clone();
        spent.0.max_runs = Some(3);
        spent.0.attempts = 3;
        assert!(blocked(&spent).unwrap().contains("all its checks"));
        spent.0.attempts = 2;
        assert!(blocked(&spent).is_none());
    }

    #[test]
    fn the_next_check_says_when_it_is_due_or_running() {
        let now = 1_000_000;
        let text = |next, checking| next_text(next, now, checking);
        assert_eq!(text(now, false), ("Due now".into(), None));
        assert_eq!(text(now - 5_000, false), ("Due now".into(), None));
        assert_eq!(text(now, true), ("Checking now".into(), None));
        assert_eq!(
            text(now + 20_000, false).1.as_deref(),
            Some("in under a minute")
        );
        assert_eq!(text(now + 5 * 60_000, false).1.as_deref(), Some("in 5m"));
    }

    #[test]
    fn outcomes_read_with_their_counts_and_reasons() {
        let run = |outcome| WatchRun {
            id: chasm_protocol::WatchRunId(1),
            started_ms: 0,
            ended_ms: Some(1),
            outcome: Some(outcome),
        };
        let ok = |alerts, baseline| WatchRunOutcome::Ok {
            records: 30,
            yes: alerts,
            no: 30 - alerts,
            unknown: 0,
            alerts,
            finding: None,
            baseline,
        };
        let results = Some("30 results".to_owned());
        assert_eq!(
            outcome_text(&run(ok(0, true))),
            ("Starting point".into(), results.clone())
        );
        assert_eq!(
            outcome_text(&run(ok(0, false))),
            ("Nothing to report".into(), results.clone())
        );
        assert_eq!(
            outcome_text(&run(ok(2, false))),
            ("2 reported".into(), results.clone())
        );
        // A first check that reports says so.
        assert_eq!(
            outcome_text(&run(ok(1, true))),
            ("1 reported".into(), results)
        );
        let failed = run(WatchRunOutcome::Failed {
            stage: WatchStage::Lookup {},
            reason: "exit 1".into(),
        });
        assert_eq!(
            outcome_text(&failed),
            ("Failed running a source: exit 1".into(), None)
        );
        assert!(outcome_failed(&failed));
    }
}
