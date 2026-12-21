//! Watches in the chat: a draft's setup card, where the user reviews the
//! lookups it runs and starts it, and the header's count of the watches
//! that run, with the popover that shows how each is doing and pauses,
//! resumes or stops it.
//!
//! `Live` lists the session's watches but not their specs, and isn't
//! republished for each check: a card or the popover fetches a watch's
//! detail ([`FetchReq::Watch`]) when it shows, so routine checks change
//! nothing else.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use chasm_model::{Harness, ModelOption, file_name, short_paths};
use chasm_protocol::{
    ActResult, Action, FetchBody, FetchReq, LiveSnapshot, Rejection, Repeat, WatchDetail, WatchEnd,
    WatchId, WatchKeyRule, WatchLifetime, WatchModel, WatchOutput, WatchPause, WatchProposal,
    WatchRev, WatchRun, WatchRunOutcome, WatchSource, WatchSpec, WatchStage, WatchState,
    WatchSummary, WatchTrigger,
};
use chasm_ui::menu::{MenuItem, MenuTrigger as _, anchored_menu, menu_panel};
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
    /// The watches whose detail is on its way, with the revision `Live`
    /// listed when it was asked.
    asking: HashMap<WatchId, WatchRev>,
    /// The watches whose latest fetch failed.
    failed: HashSet<WatchId>,
    /// The popover is open.
    pub(super) menu: bool,
    /// The pointer is on the header's mark, which toggles the popover.
    pub(super) mark_hovered: bool,
    /// The watch the popover opens for once the chat lists it running.
    menu_wanted: Option<WatchId>,
    /// The draft whose card's model menu is open.
    model_menu: Option<WatchId>,
    /// While the popover is open, keeps its times current.
    ticking: Option<Task<()>>,
    /// The drafts Check again found unchanged and still blocked, with the
    /// revision it checked.
    still_blocked: HashMap<WatchId, WatchRev>,
}

impl Watches {
    /// What a draft's setup card shows, which its row's version follows:
    /// its revision's spec (1), its loading (0) or a failure (2), whether
    /// its model menu shows, and how Check again stands.
    pub(super) fn card_state(&self, watch: &WatchSummary, rechecking: bool) -> (u8, bool, Recheck) {
        let shown = if self.spec_of(watch).is_some() {
            1
        } else if self.failed.contains(&watch.id) {
            2
        } else {
            0
        };
        (
            shown,
            self.model_menu.as_ref() == Some(&watch.id),
            self.recheck(watch, rechecking),
        )
    }

    /// How Check again stands on `watch`'s card, `pending` while it is on
    /// its way.
    fn recheck(&self, watch: &WatchSummary, pending: bool) -> Recheck {
        if pending {
            Recheck::Pending
        } else if self.still_blocked.get(&watch.id) == Some(&watch.rev) {
            Recheck::StillBlocked
        } else {
            Recheck::None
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

    /// The spec of `watch`'s latest revision, once fetched.
    fn spec_of(&self, watch: &WatchSummary) -> Option<&WatchSpec> {
        (self.details.get(&watch.id))
            .filter(|_| !self.resumed_since(watch))
            .map(|d| &d.spec)
            .filter(|s| s.rev == watch.rev)
    }

    /// Whether `watch` was resumed since its detail was fetched paused.
    /// The user resuming it may pin its programs again at the same
    /// revision, so the spec held may show them as they were.
    fn resumed_since(&self, watch: &WatchSummary) -> bool {
        (self.details.get(&watch.id)).is_some_and(|d| {
            matches!(d.summary.state, WatchState::Paused { .. })
                && matches!(watch.state, WatchState::Active {})
        })
    }
}

/// How a draft card's Check again stands.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum Recheck {
    None,
    /// Sent, without chasmd's reply yet.
    Pending,
    /// chasmd found nothing changed, and the revision shown still blocked.
    StillBlocked,
}

/// The session's drafts, for their setup cards.
pub(super) fn drafts(watches: &[WatchSummary]) -> impl Iterator<Item = &WatchSummary> {
    (watches.iter()).filter(|w| matches!(w.state, WatchState::Draft {}))
}

/// The session's watches that run, active or paused, by when they were
/// made.
pub(super) fn running(watches: &[WatchSummary]) -> Vec<&WatchSummary> {
    let mut running: Vec<_> = watches.iter().filter(|w| runs(w)).collect();
    running.sort_by_key(|w| w.created_ms);
    running
}

/// Why Start can't confirm `spec` as it is, if it can't: its first
/// problem. chasmd lists a missing program or model among them.
pub(super) fn start_blocked(spec: &WatchSpec) -> Option<String> {
    spec.problems.first().cloned()
}

/// Whether the card of `spec` offers a choice of model: it judges its
/// records and has no model, or a problem not about one of its sources,
/// which may be its model's.
pub(super) fn wants_model(spec: &WatchSpec) -> bool {
    if !spec.proposal.judged() {
        return false;
    }
    let of_source = |problem: &str| {
        (spec.proposal.sources.iter()).any(|s| {
            problem
                .strip_prefix(s.source.as_str())
                .is_some_and(|r| r.starts_with(": "))
        })
    };
    spec.proposal.model.is_none() || spec.problems.iter().any(|p| !of_source(p))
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

/// When a watch checks, for its setup card: "Every 15 minutes", or a
/// cron expression in words with its first clock time after the check it
/// makes when started, which a draft can only tell from now.
pub(crate) fn checks_text(repeat: &Repeat, now: i64) -> (String, Option<String>) {
    let next = match repeat {
        Repeat::Every { .. } => None,
        Repeat::Cron { .. } => repeat.next_after(now, now, &chrono::Local),
    };
    (
        repeat.words(),
        next.map(|at| format!("first on start, then {}", clock(at, now))),
    )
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

/// When a watch of `proposal` ends by itself: "After its first report, 20
/// checks or 7 days".
pub(crate) fn ends_text(proposal: &WatchProposal) -> String {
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
    match after.split_last() {
        None => "When you stop it".into(),
        Some((only, [])) => format!("After {only}"),
        Some((last, rest)) => format!("After {} or {last}", rest.join(", ")),
    }
}

/// A JSON pointer as the field it names: "/title" is "title",
/// "/author/name" is "author.name".
fn field_name(pointer: &str) -> String {
    (pointer.strip_prefix('/').unwrap_or(pointer).split('/'))
        .map(|part| part.replace("~1", "/").replace("~0", "~"))
        .collect::<Vec<_>>()
        .join(".")
}

/// What of each record of `source` reaches the checking model, or with
/// `skip_link` what a [`WatchTrigger::Changed`] compares, which leaves out
/// a named link: `None` when that leaves nothing.
fn record_part(source: &WatchSource, skip_link: bool) -> Option<String> {
    let link = source.link.as_deref().filter(|_| skip_link);
    let fields = &source.fields;
    match source.output {
        WatchOutput::Text {} => Some("its whole output".into()),
        WatchOutput::Json {} if fields.is_empty() => Some(match link {
            Some(_) => "each whole record except its link".into(),
            None => "each whole record".into(),
        }),
        // An empty pointer is the whole record, its link included.
        WatchOutput::Json {} if fields.iter().any(String::is_empty) => {
            Some("each whole record".into())
        }
        WatchOutput::Json {} => {
            let kept: Vec<String> = (fields.iter())
                .filter(|f| Some(f.as_str()) != link)
                .map(|f| field_name(f))
                .collect();
            (!kept.is_empty()).then(|| kept.join(", "))
        }
    }
}

/// What a watch without a model tracks of `source` under `trigger`:
/// [`WatchTrigger::Changed`] compares each item's content; the others go
/// by which items appear, told apart by their key. A source of one item
/// reports only where it is first seen.
fn tracks(trigger: WatchTrigger, source: &WatchSource) -> String {
    if trigger == (WatchTrigger::Changed {}) {
        return match record_part(source, true) {
            Some(part) => format!("Compares {part}"),
            None => "Compares nothing: its only field is the link".into(),
        };
    }
    match (source.output, &source.key) {
        (WatchOutput::Text {}, _) | (WatchOutput::Json {}, WatchKeyRule::Constant { .. }) => {
            "Counts as one item, so it reports at most once".into()
        }
        (WatchOutput::Json {}, WatchKeyRule::Pointer { pointer }) if pointer.is_empty() => {
            "Tells items apart by their whole value".into()
        }
        (WatchOutput::Json {}, WatchKeyRule::Pointer { pointer }) => {
            format!("Tells items apart by {}", field_name(pointer))
        }
    }
}

/// The items `proposal` already knows: those it ignores and those an
/// earlier scan found, or `None` when there are neither.
fn known_text(proposal: &WatchProposal) -> Option<String> {
    let counts = [
        (proposal.ignore.len(), "ignored"),
        (proposal.seeds.len(), "already seen"),
    ];
    let parts: Vec<String> = (counts.into_iter())
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{} {what}", crate::fmt::plural(n, "item", "items")))
        .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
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

/// Why a watch is paused, as a sentence.
pub(crate) fn pause_text(reason: &WatchPause) -> String {
    match reason {
        WatchPause::User {} => "Paused".into(),
        WatchPause::Failures { count, last } => {
            format!("Paused after {count} failed checks: {last}")
        }
        WatchPause::Inconclusive { count } => {
            format!("Paused after {count} checks found only uncertain results")
        }
        WatchPause::Blocked { detail } => format!("Paused: a source is blocked ({detail})"),
        WatchPause::Unsupported { detail } => {
            format!("Paused: a source isn't supported ({detail})")
        }
        WatchPause::ExecutableChanged { path } => {
            format!("Paused: {path} changed since it was reviewed")
        }
        WatchPause::ModelUnavailable { detail } => {
            format!("Paused: the checking model isn't available ({detail})")
        }
        WatchPause::Other { detail } => format!("Paused: {detail}"),
    }
}

/// Why a watch is paused, short enough for a row: the reason first, a
/// program by its file name and without the details [`pause_text`] adds.
pub(crate) fn pause_brief(reason: &WatchPause) -> String {
    match reason {
        WatchPause::Failures { count, .. } => format!("Paused after {count} failed checks"),
        WatchPause::Blocked { .. } => "Paused: a source is blocked".into(),
        WatchPause::Unsupported { .. } => "Paused: a source isn't supported".into(),
        WatchPause::ExecutableChanged { path } => {
            format!("Paused: {} changed since it was reviewed", file_name(path))
        }
        WatchPause::ModelUnavailable { .. } => "Paused: the checking model isn't available".into(),
        WatchPause::Other { detail } => format!("Paused: {}", short_paths(detail)),
        WatchPause::User {} | WatchPause::Inconclusive { .. } => pause_text(reason),
    }
}

/// Whether a pause is a problem to look at, rather than one made by hand.
pub(crate) fn pause_warns(reason: &WatchPause) -> bool {
    !matches!(reason, WatchPause::User {})
}

/// What to do instead of Resume when chasmd would refuse it for `watch`:
/// Resume takes a changed program as it is now, but an expired watch or
/// one out of checks can't run.
pub(crate) fn resume_blocked(watch: &WatchSummary, now: i64) -> Option<&'static str> {
    if watch.expires_ms.is_some_and(|at| at <= now) {
        Some("It has expired. Ask the agent to propose it again to keep watching.")
    } else if watch.max_runs.is_some_and(|max| watch.attempts >= max) {
        Some("It has run all its checks. Ask the agent to propose it again to keep watching.")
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
        WatchEnd::Discarded {} => "Cancelled",
        WatchEnd::Matched { .. } => "Ended with its finding",
        WatchEnd::Expired {} => "Expired",
        WatchEnd::MaxRuns {} => "Ran all its checks",
        WatchEnd::Archived {} => "Ended when its chat was archived",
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
            (pause_brief(reason), pause_text(reason), pause_warns(reason))
        }
        state => (state_brief(state), state_text(state), false),
    }
}

/// A watch's state in a word or a sentence: what the popover and the
/// palette's details say of it.
pub(crate) fn state_text(state: &WatchState) -> String {
    match state {
        WatchState::Draft {} => "Waiting for review".into(),
        WatchState::Active {} => "Active".into(),
        WatchState::Paused { reason, .. } => pause_text(reason),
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

/// A source's command as it runs: its pinned program, or the name
/// proposed while none is found, then its arguments.
pub(crate) fn command_line(spec: &WatchSpec, at: usize) -> String {
    let source = &spec.proposal.sources[at];
    let program = match spec.executables.get(at) {
        Some(Some(exe)) => exe.path.as_str(),
        _ => source.argv.first().map_or("", String::as_str),
    };
    std::iter::once(program)
        .chain(source.argv.iter().skip(1).map(String::as_str))
        .map(shell_word)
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

fn warning(text: impl Into<SharedString>, tone: gpui::Rgba) -> Div {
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

/// The text role of a setup card's body.
const SETUP: style::ty::Type = style::ty::LABEL;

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

    /// Asks for `watch`'s detail unless it is on its way. With `fresh`
    /// it is asked again even if held, for the popover's times and
    /// checks; otherwise only while the latest revision's isn't held.
    pub(super) fn want_watch(&mut self, watch: &WatchSummary, fresh: bool, cx: &mut Context<Self>) {
        if (self.watches.asking.get(&watch.id)).is_some_and(|asked| *asked >= watch.rev)
            || (!fresh && self.watches.spec_of(watch).is_some())
        {
            return;
        }
        self.watches.asking.insert(watch.id.clone(), watch.rev);
        let id = watch.id.clone();
        let what = FetchReq::Watch {
            session: self.session,
            watch: id.clone(),
        };
        let me = cx.entity().downgrade();
        self.hub.update(cx, |hub, _| {
            hub.fetch_then(what, me, move |chat, _, body, cx| {
                let asked = chat.watches.asking.remove(&id);
                match body {
                    Ok(FetchBody::Watch { watch }) if watch.summary.id == id => {
                        chat.watches.failed.remove(&id);
                        // A reply older than the revision held, as when a
                        // fetch crossed a revision, is dropped.
                        let held = chat.watches.details.get(&id).map(|h| h.spec.rev);
                        if held.is_none_or(|held| held <= watch.spec.rev) {
                            chat.watches.details.insert(id.clone(), *watch);
                        }
                    }
                    _ => {
                        chat.watches.failed.insert(id.clone());
                    }
                }
                // A revision listed since it was asked is asked for next, as
                // is one resumed since.
                let now = (chat.watch_list(cx).iter()).find(|w| w.id == id).cloned();
                if let Some(now) = now {
                    if asked.is_some_and(|asked| now.rev > asked) {
                        chat.want_watch(&now, false, cx);
                    } else if chat.watches.resumed_since(&now) {
                        chat.want_watch(&now, true, cx);
                    }
                }
                chat.invalidate(cx);
            })
        });
    }

    /// Follows a change to the session's watches: forgets those gone,
    /// asks for each draft's spec, and for the popover, while open, how
    /// each watch that runs is doing now, closing it once none runs.
    pub(super) fn watches_changed(&mut self, cx: &mut Context<Self>) {
        let listed: Vec<WatchSummary> = self.watch_list(cx).to_vec();
        (self.watches.details).retain(|id, _| listed.iter().any(|w| &w.id == id));
        (self.watches.still_blocked)
            .retain(|id, rev| drafts(&listed).any(|w| &w.id == id && w.rev == *rev));
        if (self.watches.model_menu.as_ref())
            .is_some_and(|id| !drafts(&listed).any(|w| &w.id == id))
        {
            self.watches.model_menu = None;
        }
        for draft in drafts(&listed) {
            self.want_watch(draft, false, cx);
        }
        let resumed: Vec<_> = (listed.iter())
            .filter(|w| self.watches.resumed_since(w))
            .collect();
        for watch in resumed {
            self.want_watch(watch, true, cx);
        }
        // Listed, the watch wanted opens the popover if it runs; a draft
        // shows its card instead.
        if let Some(wanted) = self.watches.menu_wanted.take()
            && (listed.iter()).any(|w| w.id == wanted && runs(w))
        {
            self.watches.menu = true;
            self.heartbeat_menu = false;
            self.tick_watch_menu(cx);
        }
        if self.watches.menu {
            let running = running(&listed);
            if running.is_empty() {
                self.watches.menu = false;
            }
            for watch in running {
                self.want_watch(watch, true, cx);
            }
        }
    }

    /// Acts on `watch` unless an action about it is on its way.
    fn act_on_watch(&mut self, watch: &WatchId, action: Action, cx: &mut Context<Self>) {
        let busy = Busy::Watch(self.session, watch.clone());
        self.actions.update(cx, |a, cx| a.act(busy, action, cx));
    }

    /// The programs of `watch` as the detail held of it pins them.
    #[cfg(test)]
    pub(crate) fn held_executables(
        &self,
        watch: &WatchId,
    ) -> Option<&[Option<chasm_protocol::WatchExecutable>]> {
        (self.watches.details.get(watch)).map(|d| d.spec.executables.as_slice())
    }

    /// Whether the chat can act on `watch` now.
    fn can_act_on(&self, watch: &WatchId, cx: &App) -> bool {
        self.mode == crate::chat::Mode::Active
            && self.hub.read(cx).state().can_act()
            && !(self.actions.read(cx)).is_busy(&Busy::Watch(self.session, watch.clone()))
            && !(self.actions.read(cx)).rechecking(self.session, watch)
    }

    /// Asks chasmd to confirm the draft `watch` at `rev`, the revision its
    /// card shows, after resolving its programs and problems again. A
    /// change comes back as a new revision for the card to show; nothing
    /// changed and still blocked, the card says so.
    fn check_watch_again(&mut self, watch: &WatchId, rev: WatchRev, cx: &mut Context<Self>) {
        if !self.can_act_on(watch, cx) {
            return;
        }
        self.watches.still_blocked.remove(watch);
        let action = Action::ConfirmWatch {
            session: self.session,
            watch: watch.clone(),
            rev,
        };
        let busy = Busy::WatchRecheck(self.session, watch.clone(), rev);
        let Some(sent) = self.actions.update(cx, |a, cx| a.act(busy, action, cx)) else {
            return;
        };
        let (me, id) = (cx.entity().downgrade(), watch.clone());
        self.hub.update(cx, |hub, _| {
            hub.on_acked(sent, me, move |chat, _, result, cx| {
                if let ActResult::Rejected {
                    reason: Rejection::BadWatch { .. },
                } = result
                {
                    chat.watches.still_blocked.insert(id, rev);
                }
                chat.invalidate(cx);
            })
        });
        self.invalidate(cx);
    }

    /// The setup card of the draft `id`: what it checks, how often and
    /// with which model, the sources it runs and what they send that
    /// model, with Start for the revision shown.
    pub(super) fn watch_setup_card(&self, id: &WatchId, cx: &mut Context<Self>) -> AnyElement {
        let Some(watch) = (self.watch_list(cx).iter()).find(|w| &w.id == id) else {
            return div().into_any_element();
        };
        let key = id.0.clone();
        let spec = self.watches.spec_of(watch);
        let pending = (self.actions.read(cx)).rechecking(self.session, id);
        let recheck = self.watches.recheck(watch, pending);
        let tone = style::accent();
        let head = ui::card_head(Icon::Search, tone)
            .child(ui::card_title().child(watch.title.clone()))
            .child(
                div()
                    .flex_none()
                    .ty(style::ty::CAPTION)
                    .text_color(style::faint())
                    .child("New watch"),
            );
        let mut body = div()
            .flex()
            .flex_col()
            .gap(style::space::S10)
            .px(style::space::S14)
            .pb(style::space::S10)
            .ty(SETUP)
            .text_color(style::text());
        let model = watch.model.as_ref();
        let options = model.map_or(&[][..], |m| self.watch_models(m.harness, cx));
        let (every, next) = checks_text(&watch.repeat, crate::sidebar::now_ms());
        let checks = fact("Checks", noted(every, next, SETUP, cx));
        let can = self.can_act_on(id, cx);
        let session = self.session;
        let cancel = {
            let watch = id.clone();
            ui::button(
                format!("watch-cancel-{key}"),
                "Cancel",
                Tone::Secondary,
                can,
            )
            .debug_selector({
                let key = key.clone();
                move || format!("watch-cancel-{key}")
            })
            .when(can, |b| {
                b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let action = Action::StopWatch {
                        session,
                        watch: watch.clone(),
                    };
                    this.act_on_watch(&watch, action, cx);
                }))
            })
        };
        let Some(spec) = spec else {
            let (text, note) = if self.watches.failed.contains(id) {
                (
                    "Couldn't load its sources.",
                    "It loads again when the watch changes",
                )
            } else {
                ("Loading its sources…", "")
            };
            body = body
                .child(checks)
                .child(line(text).text_color(style::faint()));
            let foot = ui::card_foot(true)
                .child(div().flex_1().min_w_0().truncate().child(note))
                .child(cancel);
            let card = ui::card(tone)
                .debug_selector(move || format!("watch-setup-{key}"))
                .child(head)
                .child(body)
                .child(foot);
            return centered(column().child(card)).into_any_element();
        };
        let proposal = &spec.proposal;
        let judged = proposal.judged();
        if !proposal.brief.trim().is_empty() {
            body = body.child(
                div()
                    .text_color(style::muted())
                    .child(proposal.brief.trim().to_owned()),
            );
        }
        // What it does, a fact a row: what the user starts.
        let mut facts = div().flex().flex_col().gap(style::space::S4).child(
            fact("Reports", reports_text(proposal.trigger, judged)).debug_selector({
                let key = key.clone();
                move || format!("watch-setup-{key}-matches")
            }),
        );
        if judged {
            facts = facts.child(fact("Match", proposal.matches.trim().to_owned()));
        }
        facts = facts.child(checks).child(fact("Ends", ends_text(proposal)));
        let named = model.map(|m| {
            noted(
                model_name(m, options),
                Some(m.harness.display_name().to_owned()),
                SETUP,
                cx,
            )
        });
        let to_model = model.map_or_else(
            || "the model you choose".to_owned(),
            |m| model_name(m, options),
        );
        if judged {
            let wants = wants_model(spec);
            let picker = wants.then(|| self.watch_model_picker(id, spec, can, cx));
            let value = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(style::space::S8)
                .children(named)
                .children(picker);
            // A button is taller than the label beside it.
            let row = fact("Model", value);
            facts = facts.child(match wants {
                true => row.items_center(),
                false => row,
            });
        } else {
            let note = Some("Sends nothing to a model".to_owned());
            facts = facts.child(fact("Model", noted("None", note, SETUP, cx)));
        }
        if let Some(known) = known_text(proposal) {
            facts = facts.child(fact("Known", known).debug_selector({
                let key = key.clone();
                move || format!("watch-setup-{key}-known")
            }));
        }
        if let Some(replaced) = &spec.replaces {
            let title = (self.watch_list(cx).iter())
                .find(|w| &w.id == replaced)
                .map_or_else(|| "An earlier watch".to_owned(), |w| w.title.clone());
            facts = facts.child(fact("Replaces", title));
        }
        body = body.child(facts);
        for caveat in &proposal.caveats {
            body = body.child(warning(caveat.clone(), style::wait()));
        }
        // Every source: its command as it runs, what a scan of it covers
        // and what it sends the model. Names tell several apart.
        let named_sources = proposal.sources.len() > 1;
        let mut sources = div()
            .flex()
            .flex_col()
            .gap(style::space::S10)
            .child(heading("Sources"));
        for (at, source) in proposal.sources.iter().enumerate() {
            let note = match judged {
                true => format!(
                    "Sends {} to {to_model}",
                    record_part(source, false).unwrap_or_default()
                ),
                false => tracks(proposal.trigger, source),
            };
            let block = div()
                .flex()
                .flex_col()
                .gap(style::r(3.))
                .when(named_sources, |b| {
                    b.child(
                        div()
                            .ty(style::ty::CAPTION)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(style::text())
                            .child(source.source.clone()),
                    )
                })
                .child(
                    div()
                        .px(style::space::S8)
                        .py(style::space::S4)
                        .rounded(style::radius::R5)
                        .bg(style::panel2())
                        .ty(style::ty::CODE)
                        .text_color(style::strong())
                        .debug_selector({
                            let key = key.clone();
                            move || format!("watch-setup-{key}-command-{at}")
                        })
                        .child(command_line(spec, at)),
                )
                .child(line(format!("Covers {}", source.coverage.trim())))
                .child(line(note));
            sources = sources.child(block);
        }
        body = body.child(sources);
        for problem in &spec.problems {
            body = body.child(warning(problem.clone(), style::fail()));
        }
        let blocked = start_blocked(spec);
        let rev = spec.rev;
        let again = blocked.is_some().then(|| {
            let enabled = can;
            let watch = id.clone();
            let label = if recheck == Recheck::Pending {
                "Checking…"
            } else {
                "Check again"
            };
            ui::button(
                format!("watch-again-{key}"),
                label,
                Tone::Secondary,
                enabled,
            )
            .relative()
            .children(crate::dev_control::maybe_target({
                let key = key.clone();
                move || format!("watch-again-{key}")
            }))
            .debug_selector({
                let key = key.clone();
                move || format!("watch-again-{key}")
            })
            .tooltip_beside(|_, cx| {
                crate::tooltip::text("Looks at its programs and problems again", cx)
            })
            .when(enabled, |b| {
                b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.check_watch_again(&watch, rev, cx);
                }))
            })
        });
        let start = {
            let enabled = can && blocked.is_none();
            let watch = id.clone();
            ui::button(
                format!("watch-start-{key}"),
                "Start watch",
                Tone::Primary,
                enabled,
            )
            .relative()
            .children(crate::dev_control::maybe_target({
                let key = key.clone();
                move || format!("watch-start-{key}")
            }))
            .debug_selector({
                let key = key.clone();
                move || format!("watch-start-{key}")
            })
            .when_some(blocked.clone(), |b, why| {
                b.tooltip_beside(move |_, cx| crate::tooltip::text(why.clone(), cx))
            })
            .when(enabled, |b| {
                b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let action = Action::ConfirmWatch {
                        session,
                        watch: watch.clone(),
                        rev,
                    };
                    this.act_on_watch(&watch, action, cx);
                }))
            })
        };
        let note = match (&blocked, recheck) {
            (Some(_), Recheck::StillBlocked) => "Still blocked: nothing changed",
            (Some(_), _) => "Fix the problems above to start it",
            (None, _) => "",
        };
        let foot = ui::card_foot(true)
            .child(div().flex_1().min_w_0().truncate().child(note))
            .child(cancel)
            .children(again)
            .child(start);
        let card = ui::card(tone)
            .debug_selector(move || format!("watch-setup-{key}"))
            .child(head)
            .child(body)
            .child(foot);
        centered(column().child(card)).into_any_element()
    }

    /// The models a check of this chat's watches can run with: those this
    /// chat's Claude, Codex or Pi agent lists, else Claude's aliases.
    /// `current` is checked.
    fn watch_model_choices(
        &self,
        current: Option<&WatchModel>,
        cx: &App,
    ) -> Vec<MenuItem<WatchModel>> {
        let choice = |harness: Harness, id: &str, name: &str, subtitle: Option<&str>| {
            let model = WatchModel {
                harness,
                model: id.to_owned(),
            };
            MenuItem::action(name.to_owned(), model.clone())
                .checked(current == Some(&model))
                .when_some(subtitle.map(str::to_owned), MenuItem::subtitle)
        };
        // Not another harness's, while a change of harness is on its way.
        let harness = self.harness();
        let listed = (self.live_ref(cx))
            .filter(|_| {
                matches!(harness, Harness::Claude | Harness::Codex | Harness::Pi)
                    && !self.harness_pending()
            })
            .map_or(&[][..], LiveSnapshot::models);
        if !listed.is_empty() {
            let mut items = vec![MenuItem::heading(harness.display_name())];
            items.extend(listed.iter().map(|m| {
                let about = m.description.as_deref().or(m.provider.as_deref());
                choice(harness, &m.id, &m.name, about)
            }));
            return items;
        }
        let mut items = vec![
            MenuItem::heading(Harness::Claude.display_name())
                .icon(Icon::Claude.path(), 13.)
                .icon_color(style::claude()),
        ];
        items.extend(
            [("haiku", "Haiku"), ("sonnet", "Sonnet"), ("opus", "Opus")]
                .into_iter()
                .map(|(id, name)| choice(Harness::Claude, id, name, None)),
        );
        items
    }

    /// The draft `id`'s choice of model, which sends its revision `spec`
    /// again with the model picked. Nothing is picked for the user.
    fn watch_model_picker(
        &self,
        id: &WatchId,
        spec: &WatchSpec,
        can: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = id.0.clone();
        let open = can && self.watches.model_menu.as_ref() == Some(id);
        let label = match spec.proposal.model {
            Some(_) => "Change model",
            None => "Choose model",
        };
        // The button and its menu share it, so the button closes the menu.
        let owner = (cx.entity_id(), "watch-model-menu", key.clone());
        let toggle = {
            let watch = id.clone();
            let owner = owner.clone();
            ui::button(format!("watch-model-{key}"), label, Tone::Secondary, can)
                .relative()
                .children(crate::dev_control::maybe_target({
                    let key = key.clone();
                    move || format!("watch-model-{key}")
                }))
                .debug_selector({
                    let key = key.clone();
                    move || format!("watch-model-{key}")
                })
                .when(can, |b| {
                    b.on_menu_click(
                        owner,
                        cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.watches.model_menu = Some(watch.clone());
                            this.invalidate(cx);
                        }),
                    )
                })
        };
        let menu = open.then(|| {
            let items = self.watch_model_choices(spec.proposal.model.as_ref(), cx);
            let this = cx.entity().downgrade();
            let dismiss = this.clone();
            let (session, watch, base) = (self.session, id.clone(), spec.rev);
            let proposal = spec.proposal.clone();
            anchored_menu(
                menu_panel(
                    &items,
                    move |model: WatchModel, _, cx| {
                        let mut proposal = proposal.clone();
                        proposal.model = Some(model);
                        let action = Action::ReviseWatch {
                            session,
                            watch: watch.clone(),
                            base,
                            proposal: Box::new(proposal),
                            from: None,
                        };
                        this.update(cx, |this, cx| {
                            this.watches.model_menu = None;
                            this.act_on_watch(&watch, action, cx);
                            this.invalidate(cx);
                        })
                        .ok();
                    },
                    move |_, cx| {
                        dismiss
                            .update(cx, |this, cx| {
                                this.watches.model_menu = None;
                                this.invalidate(cx);
                            })
                            .ok();
                    },
                )
                .filterable("Filter models")
                .owner(owner)
                .described(96.),
            )
            .id("watch-model-menu")
            .anchor(gpui::Anchor::TopLeft)
            .offset_y(style::r(4.))
        });
        div()
            .relative()
            .child(toggle)
            .children(menu.map(|m| div().absolute().bottom_0().left_0().child(m)))
            .into_any_element()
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
            let running: Vec<_> = running(self.watch_list(cx)).into_iter().cloned().collect();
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
                        .cloned()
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
                "Checks again now with its programs as they are, keeping what it remembers",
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
                true => warning(pause_text(reason), style::wait()),
                false => marked(Icon::Pause, pause_text(reason), style::text2()),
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
    use chasm_protocol::{WatchExecutable, WatchLimits, WatchProposal};

    use super::*;

    pub(crate) fn summary(id: &str, state: WatchState) -> WatchSummary {
        WatchSummary {
            id: WatchId(id.into()),
            session: crate::chat::tests::session(1),
            profile: "default".into(),
            title: format!("Crash reports {id}"),
            state,
            rev: WatchRev(1),
            confirmed: None,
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

    pub(crate) fn detail(summary: &WatchSummary, problems: Vec<String>) -> WatchDetail {
        WatchDetail {
            summary: summary.clone(),
            spec: WatchSpec {
                rev: summary.rev,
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
                executables: vec![Some(WatchExecutable {
                    path: "/usr/local/bin/feed".into(),
                    sha256: "ab".repeat(32),
                })],
                problems,
                replaces: None,
            },
            runs: vec![],
        }
    }

    #[test]
    fn a_watch_without_a_model_says_what_it_tracks_for_its_trigger() {
        let s = summary("w1", WatchState::Draft {});
        let mut source = detail(&s, vec![]).spec.proposal.sources.remove(0);
        let new = WatchTrigger::New {};
        let changed = WatchTrigger::Changed {};
        assert_eq!(tracks(new, &source), "Tells items apart by number");
        assert_eq!(tracks(changed, &source), "Compares title, state");
        // Its link isn't compared.
        source.fields.push("/url".into());
        assert_eq!(tracks(changed, &source), "Compares title, state");
        source.fields = vec!["/url".into()];
        assert_eq!(
            tracks(changed, &source),
            "Compares nothing: its only field is the link"
        );
        // The whole record by an empty pointer keeps its link.
        source.fields = vec!["".into(), "/title".into()];
        assert_eq!(tracks(changed, &source), "Compares each whole record");
        source.fields.clear();
        assert_eq!(
            tracks(changed, &source),
            "Compares each whole record except its link"
        );
        assert_eq!(
            record_part(&source, false).as_deref(),
            Some("each whole record")
        );
        source.key = WatchKeyRule::Constant { key: "page".into() };
        assert_eq!(
            tracks(new, &source),
            "Counts as one item, so it reports at most once"
        );
        source.output = WatchOutput::Text {};
        source.link = None;
        assert_eq!(tracks(changed, &source), "Compares its whole output");
        assert_eq!(
            tracks(WatchTrigger::FirstQualifying {}, &source),
            "Counts as one item, so it reports at most once"
        );
    }

    #[test]
    fn a_cadence_reads_in_words() {
        let words = |every_ms| Repeat::Every { every_ms }.words();
        assert_eq!(words(900_000), "Every 15 minutes");
        assert_eq!(words(3_600_000), "Every hour");
        assert_eq!(words(90_000), "Every 90 seconds");
        assert_eq!(words(86_400_000), "Every day");
        assert_eq!(words(60_500), "Every 60.5 seconds");
        assert_eq!(duration_words(86_400_000), "1 day");
        assert_eq!(duration_words(7_200_000), "2 hours");
    }

    #[test]
    fn a_clock_schedule_reads_in_words_with_its_next_time() {
        let cron = Repeat::Cron {
            cron: "0 9 * * 1-5".into(),
        };
        let now = crate::sidebar::now_ms();
        let (words, next) = checks_text(&cron, now);
        assert_eq!(words, "Weekdays at 9:00");
        assert!(next.is_some_and(|n| n.starts_with("first on start, then ")));
        let every = Repeat::Every { every_ms: 900_000 };
        assert_eq!(checks_text(&every, now), ("Every 15 minutes".into(), None));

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
    fn a_command_shows_its_pinned_program_and_quoted_arguments() {
        let s = summary("w1", WatchState::Draft {});
        let d = detail(&s, vec![]);
        assert_eq!(
            command_line(&d.spec, 0),
            "/usr/local/bin/feed search 'crash on start'"
        );
        // Without a program found, the name proposed.
        let mut spec = d.spec;
        spec.executables = vec![None];
        assert_eq!(command_line(&spec, 0), "feed search 'crash on start'");
        // A path with a space reads as one word; what would hide shows.
        spec.executables = d_exe("/opt/My Tools/feed");
        spec.proposal.sources[0].argv = vec!["feed".into(), "a\nb".into(), "x\u{202E}y".into()];
        assert_eq!(
            command_line(&spec, 0),
            r"'/opt/My Tools/feed' $'a\u000ab' $'x\u202ey'"
        );
    }

    fn d_exe(path: &str) -> Vec<Option<chasm_protocol::WatchExecutable>> {
        vec![Some(WatchExecutable {
            path: path.into(),
            sha256: "0".repeat(64),
        })]
    }

    #[test]
    fn the_known_line_counts_ignored_and_known_items() {
        let s = summary("w1", WatchState::Draft {});
        let mut p = detail(&s, vec![]).spec.proposal;
        assert_eq!(known_text(&p), None);
        let key = chasm_protocol::WatchKey {
            source: "issues".into(),
            id: "1".into(),
        };
        p.ignore = vec![key.clone()];
        assert_eq!(known_text(&p).as_deref(), Some("1 item ignored"));
        let seed = chasm_protocol::WatchSeed { key, last: None };
        p.seeds = vec![seed.clone(), seed];
        assert_eq!(
            known_text(&p).as_deref(),
            Some("1 item ignored, 2 items already seen")
        );
        p.ignore.clear();
        assert_eq!(known_text(&p).as_deref(), Some("2 items already seen"));
    }

    #[test]
    fn what_a_watch_reports_follows_its_trigger_and_whether_it_is_judged() {
        let new = WatchTrigger::New {};
        assert_eq!(reports_text(new, true), "New items that match");
        assert_eq!(reports_text(new, false), "New items");
        let first = WatchTrigger::FirstQualifying {};
        assert_eq!(
            reports_text(first, true),
            "Each matching item once, current ones too"
        );
        assert_eq!(
            reports_text(first, false),
            "Each item once, current ones too"
        );
        let crossing = WatchTrigger::Crossing {};
        assert_eq!(reports_text(crossing, true), "Items that start to match");
        let changed = WatchTrigger::Changed {};
        assert_eq!(reports_text(changed, true), "Changes to items that match");
        assert_eq!(reports_text(changed, false), "Changes to items");
    }

    #[test]
    fn a_watch_ends_at_its_first_report_or_a_limit_or_when_stopped() {
        let s = summary("w1", WatchState::Draft {});
        let mut p = detail(&s, vec![]).spec.proposal;
        assert_eq!(ends_text(&p), "When you stop it");
        p.max_runs = Some(20);
        assert_eq!(ends_text(&p), "After 20 checks");
        p.expires_in_ms = Some(7 * 86_400_000);
        assert_eq!(ends_text(&p), "After 20 checks or 7 days");
        p.lifetime = WatchLifetime::Once {};
        assert_eq!(ends_text(&p), "After its first report, 20 checks or 7 days");
        p.max_runs = None;
        p.expires_in_ms = None;
        assert_eq!(ends_text(&p), "After its first report");
    }

    #[test]
    fn a_pointer_reads_as_the_field_it_names() {
        assert_eq!(field_name("/title"), "title");
        assert_eq!(field_name("/author/name"), "author.name");
        assert_eq!(field_name("/a~1b/c~0d"), "a/b.c~d");
        assert_eq!(field_name("title"), "title");
    }

    #[test]
    fn pauses_read_short_with_the_reason_first() {
        let changed = WatchPause::ExecutableChanged {
            path: "/tmp/chasm-routed-4248cda123d55af5/fixture/feed".into(),
        };
        assert_eq!(
            pause_brief(&changed),
            "Paused: feed changed since it was reviewed"
        );
        assert!(pause_text(&changed).contains("/tmp/chasm-routed-4248cda123d55af5/fixture/feed"));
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
            let mut watch = summary("w1", state);
            watch.confirmed = Some(watch.rev);
            (watch, reason)
        };
        let blocked = |(w, _): &(WatchSummary, WatchPause)| resume_blocked(w, 1_000);
        // Resume pins a changed program again.
        let changed = paused(WatchPause::ExecutableChanged {
            path: "/x/feed".into(),
        });
        assert!(blocked(&changed).is_none());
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
    fn a_model_shows_by_the_name_the_composer_gives_it() {
        let haiku = WatchModel {
            harness: Harness::Claude,
            model: "haiku".into(),
        };
        let listed = [ModelOption {
            id: "haiku".into(),
            name: "Haiku 5.5".into(),
            ..ModelOption::default()
        }];
        assert_eq!(model_name(&haiku, &listed), "Haiku 5.5");
    }

    #[test]
    fn start_is_blocked_by_a_problem() {
        let s = summary("w1", WatchState::Draft {});
        assert_eq!(start_blocked(&detail(&s, vec![]).spec), None);
        let problem = "issues: feed not found".to_owned();
        assert_eq!(
            start_blocked(&detail(&s, vec![problem.clone()]).spec),
            Some(problem)
        );
    }

    #[test]
    fn a_missing_model_or_a_problem_not_a_source_s_wants_a_model() {
        let s = summary("w1", WatchState::Draft {});
        assert!(!wants_model(&detail(&s, vec![]).spec));
        // A source's own problem is no reason to change the model.
        let missing = "issues: feed not found".to_owned();
        assert!(!wants_model(&detail(&s, vec![missing]).spec));
        let judge =
            "Antigravity can't check watches; choose a Claude Code, Codex or Pi model".to_owned();
        assert!(wants_model(&detail(&s, vec![judge]).spec));
        let mut none = s.clone();
        none.model = None;
        assert!(wants_model(&detail(&none, vec![]).spec));
        // Without matches it runs no model: there is none to choose.
        let mut unjudged = detail(&none, vec![]).spec;
        unjudged.proposal.matches.clear();
        unjudged.proposal.model = None;
        assert!(!wants_model(&unjudged));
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
