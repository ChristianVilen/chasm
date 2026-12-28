//! A session's native subagents as every surface shows them: the chat's
//! cards, dock and pane, the header, the tabs and the sidebar.
//!
//! A subagent is its task ([`TaskId`]). What is known of one is spread
//! over its launch item, its task in [`LiveState`] and its report item,
//! or for a detached child (agy's) its work in [`LiveState::children`];
//! [`Subagent`] puts them together, taking each fact from the freshest
//! source that has it. Any of them may be missing: the launch item may be
//! on a page of the timeline that isn't loaded, the task gone with its
//! run, the report not yet made.

pub mod status;
pub mod tape;

#[cfg(any(test, feature = "test-support"))]
pub mod fixtures;

use chasm_model::{
    ChildWork, Harness, Item, ItemBody, ItemId, LiveState, RunState, StepCounts, StepKind,
    StepMark, SubagentPhase, SubagentStats, TaskId, TaskKind, TaskState, TaskStatus,
};
use chasm_protocol::TimelineRow;
use chasm_protocol::{Action, SessionId};
use gpui::{AnyElement, IntoElement as _, Styled as _};

use crate::times::AsOf;

pub use status::{Crew, Status};
pub use tape::{TapeForm, step_tape};

/// What a subagent is called where no model is known.
pub const FALLBACK_NAME: &str = "Agent";

/// The kind of agent Claude runs when none is asked for, which its chip
/// leaves unsaid.
const DEFAULT_KIND: &str = "general-purpose";

/// The ticks the compact step tape shows at most.
pub const COMPACT_TICKS: usize = 21;

/// A request to show subagent `task` of `session` in its chat's agent
/// pane, from outside the chat: the shell shows the session, then opens
/// it (`Shell::open_subagent` in the app).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenSubagent {
    pub session: SessionId,
    pub task: TaskId,
}

/// One subagent as the app shows it, from whatever is known of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Subagent {
    /// Its task: its identity, and its scope's. `None` only while its
    /// launch is still being written and no task is reported for it.
    pub task: Option<TaskId>,
    /// Its launch item, when known, loaded or not.
    pub launch: Option<ItemId>,
    /// Its report item, once made.
    pub report: Option<ItemId>,
    /// What it was asked to do, in a few words.
    pub title: String,
    /// The brief the lead gave it, where its launch item is loaded.
    pub prompt: Option<String>,
    /// Its kind of agent, such as `Explore`.
    pub agent_type: Option<String>,
    /// The model it runs, or was asked to run, as the provider names it.
    pub model: Option<String>,
    /// Its model's name as its session's harness and models give it,
    /// once [`Self::name_model`] has named it.
    pub model_name: Option<String>,
    /// The reasoning effort it runs at, where its harness tells: as its
    /// launch says, or as its model's ID names it once [`Self::name_model`]
    /// has named it. `None` where nothing says, never a guess.
    pub effort: Option<String>,
    /// The efforts its model takes, lowest first, as its session's models
    /// list them, or its harness's for one that lists none, once
    /// [`Self::name_model`] has found them.
    pub efforts: Vec<String>,
    pub phase: SubagentPhase,
    /// It was launched into the background.
    pub background: bool,
    /// What it is doing now, while it works, such as `Reading dock.rs`.
    pub activity: Option<String>,
    /// The provider's name of the tool it used last, while it works.
    pub tool: Option<String>,
    /// The steps it has taken, where anything counts them.
    pub steps: Option<u32>,
    pub tape: Tape,
    pub tokens: Option<u64>,
    pub started_ms: Option<i64>,
    pub ended_ms: Option<i64>,
    /// What it reported of its work: duration and files. Its tape is
    /// [`Self::tape`].
    pub stats: SubagentStats,
    /// What it reported, whole as far as loaded: its report item's text,
    /// or the result of one that reports in its result.
    pub report_text: Option<String>,
    /// The provider's ID of the agent, beside the task's.
    pub agent_id: Option<String>,
    /// Its transcript or output file.
    pub output_file: Option<String>,
    /// It has a transcript of its own to open in the pane: it has a task
    /// and was launched by an item.
    pub openable: bool,
}

/// The steps a subagent took as its tape draws them: each kept one's
/// kind and mark, oldest first, and every step counted by kind.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tape {
    pub marks: Vec<(StepKind, StepMark)>,
    pub counts: StepCounts,
}

impl Tape {
    /// Every step taken, those no longer kept too.
    pub fn total(&self) -> u32 {
        (self.counts.total()).max(u32::try_from(self.marks.len()).unwrap_or(u32::MAX))
    }

    /// The latest `n` marks at most, oldest first.
    pub fn last(&self, n: usize) -> &[(StepKind, StepMark)] {
        &self.marks[self.marks.len().saturating_sub(n)..]
    }

    fn of_task(task: &TaskState, live: &LiveState) -> Self {
        Self {
            marks: task.step_marks(live).collect(),
            counts: task.tape.counts,
        }
    }

    fn ended(tape: &chasm_model::StepTape) -> Self {
        Self {
            marks: tape.marks(false, false).collect(),
            counts: tape.counts,
        }
    }
}

/// What a launch item says of its subagent.
#[derive(Clone, Copy)]
struct LaunchBody<'a> {
    description: &'a String,
    prompt: &'a String,
    result: &'a Option<chasm_model::ToolResult>,
    ended_ms: &'a Option<i64>,
    agent: &'a chasm_model::AgentInfo,
}

/// What a report item says of its subagent.
#[derive(Clone, Copy)]
struct ReportBody<'a> {
    launch: &'a Option<ItemId>,
    title: &'a String,
    model: &'a Option<String>,
    agent_type: &'a Option<String>,
    outcome: &'a chasm_model::SubagentOutcome,
    text: &'a Option<String>,
    stats: &'a chasm_model::SubagentStats,
    output_file: &'a Option<String>,
}

impl Subagent {
    /// Its kind of agent, where one other than the default is known, as
    /// its chip says it.
    pub fn kind(&self) -> Option<String> {
        (self.agent_type.as_deref())
            .map(str::trim)
            .filter(|k| !k.is_empty() && *k != DEFAULT_KIND)
            .map(str::to_lowercase)
    }

    /// Its model as people say it, else [`FALLBACK_NAME`].
    pub fn name(&self) -> String {
        match &self.model_name {
            Some(name) => name.clone(),
            None => display_name(self.model.as_deref()),
        }
    }

    /// Names its model as a session of `harness`, whose models are
    /// `options`, does ([`model_name_in`]).
    /// An agy model ID naming an effort gives its effort; a listed model
    /// that takes no effort has none.
    pub fn name_model(&mut self, harness: Harness, options: &[chasm_model::ModelOption]) {
        let Some(model) = (self.model.as_deref().map(str::trim)).filter(|m| !m.is_empty()) else {
            return;
        };
        self.model_name = Some(model_name_in(model, harness, options));
        let listed = match harness {
            Harness::Agy => {
                if let (_, Some(effort)) = model_variant(model, options) {
                    self.effort = Some(effort);
                }
                variant_of(model, options)
            }
            h if h.caps().reported_models => chasm_model::ModelOption::find(options, model),
            // Its efforts are the harness's, as the effort pill's are.
            h => {
                self.efforts = h.efforts().iter().map(|e| (*e).to_owned()).collect();
                None
            }
        };
        if let Some(option) = listed {
            if option.efforts.is_empty() {
                self.effort = None;
            }
            self.efforts.clone_from(&option.efforts);
        }
    }

    /// It hasn't ended.
    pub fn is_live(&self) -> bool {
        self.phase.is_live()
    }

    /// How long it has worked as of `now_ms`, or worked in all once
    /// ended; `None` where its start isn't known.
    pub fn elapsed_ms(&self, now_ms: i64) -> Option<i64> {
        if self.is_live() {
            return Some((now_ms - self.started_ms?).max(0));
        }
        (self.stats.duration_ms)
            .or_else(|| Some(self.ended_ms? - self.started_ms?))
            .map(|ms| ms.max(0))
    }

    /// [`Self::elapsed_ms`] as the app writes a duration: `12s`, `3m 05s`.
    pub fn elapsed_text(&self, now_ms: i64) -> Option<String> {
        Some(crate::fmt::duration(self.elapsed_ms(now_ms)? / 1000))
    }

    /// Calls it [`SubagentPhase::Starting`] where it is at work but has
    /// taken no step and says nothing of what it does, and its harness
    /// `tells_steps`: one that reports none may be well into its work.
    /// Every surface that names its phase reads it after this.
    pub fn settle_starting(&mut self, tells_steps: bool) {
        let says = (self.activity.as_deref()).is_some_and(|a| !a.trim().is_empty());
        let unstarted = self.task.is_some() && self.step_count().unwrap_or(0) == 0 && !says;
        if tells_steps && unstarted && self.phase == SubagentPhase::Working {
            self.phase = SubagentPhase::Starting;
        }
    }

    /// The most anything counts of its steps.
    pub fn step_count(&self) -> Option<u32> {
        let tape = self.tape.total();
        match (self.steps, tape) {
            (None, 0) => None,
            (steps, tape) => Some(tape.max(steps.unwrap_or(0))),
        }
    }

    /// One from its parts, of which at least one is there.
    fn assemble(parts: &Parts<'_>, live: Option<&LiveState>) -> Option<Self> {
        let task_id = parts.task_id.clone();
        let task = parts.task;
        let launch = parts.launch;
        let report = parts.report;
        // A detached child's work, which names its task.
        let child = (live.into_iter().flat_map(|l| &l.children))
            .find(|c| task_id.as_ref() == Some(&c.task()));
        if task.is_none() && launch.is_none() && report.is_none() {
            return None;
        }
        let empty = LiveState::default();
        let live_or_empty = live.unwrap_or(&empty);
        let (launch_body, launch_item) = match launch.map(|i| (&i.body, i)) {
            Some((
                ItemBody::Subagent {
                    description,
                    prompt,
                    result,
                    ended_ms,
                    agent,
                    ..
                },
                item,
            )) => (
                Some(LaunchBody {
                    description,
                    prompt,
                    result,
                    ended_ms,
                    agent,
                }),
                Some(item),
            ),
            _ => (None, None),
        };
        let report_body = match report.map(|i| &i.body) {
            Some(ItemBody::SubagentReport {
                launch,
                title,
                model,
                agent_type,
                outcome,
                text,
                stats,
                output_file,
                ..
            }) => Some(ReportBody {
                launch,
                title,
                model,
                agent_type,
                outcome,
                text,
                stats,
                output_file,
            }),
            _ => None,
        };
        let agent = launch_body.map(|b| b.agent);
        // Where it is: its report says how it ended, whatever an older
        // snapshot of the rest says; then its launch item, then its task.
        // A launch item not yet told its task knows less than the task.
        let told = launch_item
            .is_some_and(|i| matches!(&i.body, ItemBody::Subagent { task: Some(_), .. }));
        let phase = (report_body.map(|r| SubagentPhase::from(*r.outcome)))
            .or_else(|| {
                (told || task.is_none())
                    .then(|| launch_item.and_then(|item| item.subagent_phase(live_or_empty)))
                    .flatten()
            })
            .or_else(|| task.map(|t| t.phase(live_or_empty)))
            .unwrap_or(SubagentPhase::Working);
        let title = [
            task.map(|t| t.description.as_str()),
            launch_body.map(|b| b.description.as_str()),
            report_body.map(|r| r.title.as_str()),
        ]
        .into_iter()
        .flatten()
        .map(chasm_model::one_line)
        .find(|t| !t.is_empty())
        .unwrap_or_default();
        // A resolved model wins wherever it is told; a requested one only
        // fills a model nobody has named.
        fn named(m: Option<&str>) -> Option<&str> {
            m.map(str::trim).filter(|m| !m.is_empty())
        }
        let model = named(agent.and_then(|a| a.model.as_deref()))
            .or_else(|| named(report_body.and_then(|r| r.model.as_deref())))
            .or_else(|| named(task.and_then(|t| t.model.as_deref())))
            .or_else(|| named(child.and_then(|c| c.model.as_deref())))
            .or_else(|| named(agent.and_then(|a| a.requested_model.as_deref())))
            .map(str::to_owned);
        let agent_type = (agent.and_then(|a| a.agent_type.as_deref()))
            .or_else(|| report_body.and_then(|r| r.agent_type.as_deref()))
            .or_else(|| task.and_then(|t| t.agent_type.as_deref()))
            .map(str::to_owned);
        let mut stats = agent.map(|a| (*a.stats).clone()).unwrap_or_default();
        if let Some(r) = report_body {
            stats.merge(r.stats.clone());
        }
        // The tape: the live task's while it works, else the whole one an
        // item or a detached child's work keeps, else what the ended task
        // kept.
        let kept = [Some(&stats.tape), child.map(|c| &c.tape)]
            .into_iter()
            .flatten()
            .find(|t| !t.is_empty());
        let tape = match (task, kept) {
            (Some(t), _) if phase.is_live() => Tape::of_task(t, live_or_empty),
            (_, Some(kept)) => Tape::ended(kept),
            (Some(t), None) => Tape::ended(&t.tape),
            (None, None) => Tape::default(),
        };
        stats.tape = chasm_model::StepTape::default();
        let progress = task.map(|t| &t.progress);
        let steps = (task.and_then(TaskState::step_count))
            .into_iter()
            .chain(stats.steps)
            .chain(child.map(|c| c.step_count))
            .max();
        let report_text = match (report_body, launch_body) {
            (Some(r), _) => r.text.clone(),
            // A detached child's call only started it; it reports in its
            // last message, once it settles.
            (None, _) if child.is_some() => (child.and_then(ChildWork::report))
                .filter(|_| !phase.is_live())
                .map(str::to_owned),
            // One that reports in its result; a background launch's result
            // is its acknowledgement, never its report.
            (
                None,
                Some(LaunchBody {
                    result: Some(result),
                    agent,
                    ..
                }),
            ) if !agent.background && !agent.detached => Some(result.preview.clone()),
            _ => None,
        }
        .filter(|t| !t.trim().is_empty());
        // The earliest known start, so its clock runs on unbroken from its
        // launch once its task arrives.
        let started_ms = (task.and_then(|t| t.started_ms))
            .into_iter()
            .chain(child.and_then(|c| c.started_ms))
            .chain(launch_item.map(|i| i.at_ms))
            .min();
        let ended_ms = (launch_body.and_then(|b| *b.ended_ms))
            .or(report.map(|r| r.at_ms))
            .or(child.and_then(|c| c.ended_ms))
            .filter(|_| !phase.is_live());
        // Its report, once made, says which launch is its own
        // ([`Parts::claims`]); before that its task does.
        let launch_id = (launch.map(|i| i.id.clone())).or_else(|| match report_body {
            Some(r) => r.launch.clone(),
            None => task.and_then(|t| t.item.clone()),
        });
        let launched = launch_id.is_some() || task.is_some_and(|t| t.item.is_some());
        Some(Self {
            openable: task_id.is_some() && launched,
            task: task_id,
            launch: launch_id,
            report: (report.map(|r| r.id.clone())).or_else(|| agent.and_then(|a| a.report.clone())),
            title,
            prompt: launch_body
                .map(|b| b.prompt.trim().to_owned())
                .filter(|p| !p.is_empty()),
            agent_type,
            model,
            model_name: None,
            effort: (agent.and_then(|a| a.effort.as_deref()).map(str::trim))
                .filter(|e| !e.is_empty())
                .map(str::to_owned),
            efforts: Vec::new(),
            phase,
            background: agent.is_some_and(|a| a.background) || task.is_some_and(|t| t.backgrounded),
            activity: (progress.and_then(|p| p.activity.clone())).filter(|_| phase.is_live()),
            tool: (progress.and_then(|p| p.tool.clone())).filter(|_| phase.is_live()),
            steps,
            tape,
            tokens: (stats.tokens).or(progress.and_then(|p| p.tokens)),
            started_ms,
            ended_ms,
            report_text,
            agent_id: agent.and_then(|a| a.agent_id.clone()),
            output_file: (agent.and_then(|a| a.output_file.clone()))
                .or_else(|| report_body.and_then(|r| r.output_file.clone())),
            stats,
        })
    }
}

/// `model` as people say it, else [`FALLBACK_NAME`].
pub fn display_name(model: Option<&str>) -> String {
    match model.map(str::trim).filter(|m| !m.is_empty()) {
        Some(model) => chasm_model::model_short_name(model),
        None => FALLBACK_NAME.to_owned(),
    }
}

/// The name of model `id` among `options`, and the effort it names: an
/// agent that lists each effort of a model as a model of its own, as agy
/// does, names a model at an effort `<model>-<effort>`, at any effort of
/// its own, listed for the session or not.
pub fn model_variant(id: &str, options: &[chasm_model::ModelOption]) -> (String, Option<String>) {
    match listed_variant(id, options) {
        Some((option, effort)) => (option.name.clone(), effort.map(str::to_owned)),
        None => (chasm_model::model_short_name(id), None),
    }
}

/// The listed model agy model `id` is, or is of at an effort.
fn variant_of<'a>(
    id: &str,
    options: &'a [chasm_model::ModelOption],
) -> Option<&'a chasm_model::ModelOption> {
    listed_variant(id, options).map(|(option, _)| option)
}

/// The option model `id` is, with no effort, or is of at the effort its
/// ID names ([`model_variant`]).
fn listed_variant<'a, 'i>(
    id: &'i str,
    options: &'a [chasm_model::ModelOption],
) -> Option<(&'a chasm_model::ModelOption, Option<&'i str>)> {
    if let Some(option) = options.iter().find(|o| o.id == id) {
        return Some((option, None));
    }
    options.iter().find_map(|option| {
        (id.strip_prefix(option.id.as_str()))
            .and_then(|rest| rest.strip_prefix('-'))
            .filter(|e| {
                !option.efforts.is_empty()
                    && !e.is_empty()
                    && e.chars().all(|c| c.is_ascii_alphanumeric())
            })
            .map(|effort| (option, Some(effort)))
    })
}

/// What subagent model `model` of a session of `harness` is called, with
/// `options` its session's models, as the session's model pill names its
/// lead's: by its listed name where the harness reports its models. agy
/// names a model at an effort `<model>-<effort>`, which reads as the
/// model it is of.
pub fn model_name_in(
    model: &str,
    harness: Harness,
    options: &[chasm_model::ModelOption],
) -> String {
    match harness {
        Harness::Agy => model_variant(model, options).0,
        h if h.caps().reported_models => chasm_model::ModelOption::find(options, model)
            .map_or_else(|| chasm_model::model_short_name(model), |o| o.name.clone()),
        _ => chasm_model::model_short_name(model),
    }
}

/// The word for where a subagent is: `Working`, `Needs approval`.
pub fn phase_word(phase: SubagentPhase, as_of: AsOf) -> &'static str {
    match phase {
        SubagentPhase::Starting if as_of.lost() => "Was starting",
        SubagentPhase::Working if as_of.lost() => "Was working",
        SubagentPhase::Starting => "Starting",
        SubagentPhase::Working => "Working",
        SubagentPhase::NeedsApproval => "Needs approval",
        SubagentPhase::Finished => "Finished",
        SubagentPhase::Failed => "Failed",
        SubagentPhase::Stopped => "Stopped",
    }
}

/// The colour a subagent's phase is told in, in words.
pub fn phase_color(phase: SubagentPhase, as_of: AsOf) -> gpui::Rgba {
    match phase {
        SubagentPhase::Starting | SubagentPhase::Working if as_of.lost() => crate::style::soft(),
        SubagentPhase::Starting | SubagentPhase::Working => crate::style::working_text(),
        SubagentPhase::NeedsApproval | SubagentPhase::Stopped => crate::style::wait(),
        SubagentPhase::Finished => crate::style::muted(),
        SubagentPhase::Failed => crate::style::fail(),
    }
}

/// The glyph of an agent in `phase`, in the phase's colour; a working one
/// turns while its machine is there.
pub fn phase_glyph(phase: SubagentPhase, as_of: AsOf) -> AnyElement {
    use crate::icons::{Icon, icon};
    use crate::style::icon::I12;
    let color = phase_color(phase, as_of);
    let glyph = match phase {
        SubagentPhase::Starting | SubagentPhase::Working => {
            return chasm_app_base::ui::working(I12, as_of);
        }
        SubagentPhase::NeedsApproval => Icon::StatusApproval,
        SubagentPhase::Finished => Icon::StatusDone,
        SubagentPhase::Failed => Icon::StatusFailed,
        SubagentPhase::Stopped => Icon::StatusStopped,
    };
    icon(glyph, I12)
        .flex_none()
        .text_color(color)
        .into_any_element()
}

/// The session's subagents, from its live state and `main`, the loaded
/// rows of its main timeline (`TimelineView::rows.values()`), in the
/// order they started. One whose launch item isn't loaded is still listed
/// from its task or its report; a subagent's own subagents are left to
/// its transcript.
pub fn subagents<'a>(
    live: Option<&'a LiveState>,
    main: impl IntoIterator<Item = &'a TimelineRow>,
) -> Vec<Subagent> {
    let mut all: Vec<Subagent> = (join(live, main).iter())
        .filter_map(|p| Subagent::assemble(p, live))
        .collect();
    all.sort_by_key(|s| s.started_ms.unwrap_or(i64::MAX));
    all
}

/// Subagent `task` of the session, as [`subagents`] would list it.
pub fn find<'a>(
    live: Option<&'a LiveState>,
    main: impl IntoIterator<Item = &'a TimelineRow>,
    task: &TaskId,
) -> Option<Subagent> {
    let parts = join(live, main);
    let part = parts.iter().find(|p| p.task_id.as_ref() == Some(task))?;
    Subagent::assemble(part, live)
}

/// The subagent launch item `item` started, as [`subagents`] would list
/// it, whether or not it has a task yet: for its card. `None` for any
/// other item.
pub fn of_launch<'a>(
    item: &'a Item,
    live: Option<&'a LiveState>,
    main: impl IntoIterator<Item = &'a TimelineRow>,
) -> Option<Subagent> {
    if !matches!(item.body, ItemBody::Subagent { .. }) {
        return None;
    }
    // The card's own item, loaded or not among `main`.
    let mut parts = join(live, main.into_iter().filter(|r| r.item.id != item.id));
    let mut solo = Vec::new();
    let part = match (parts.iter_mut()).find(|p| p.claims(item)) {
        Some(part) => part,
        None => {
            solo.push(Parts::default());
            &mut solo[0]
        }
    };
    part.launch = Some(item);
    if part.task_id.is_none()
        && let Some(task) = launch_task(item, live)
    {
        part.task = live
            .and_then(|l| l.task(&task))
            .filter(|t| t.is_own_subagent());
        part.task_id = Some(task);
    }
    Subagent::assemble(part, live)
}

/// What is known of one subagent, by source.
#[derive(Default)]
struct Parts<'a> {
    task_id: Option<TaskId>,
    task: Option<&'a TaskState>,
    launch: Option<&'a Item>,
    report: Option<&'a Item>,
}

impl Parts<'_> {
    /// Whether launch item `item` is this subagent's: it names the task,
    /// or the report names it, or the task does. Where the report names
    /// another launch, or none while `item` has a result of its own, it
    /// is not: the reducer keeps a launch that got its own result before
    /// its task named it apart.
    fn claims(&self, item: &Item) -> bool {
        let named = |id: &Option<ItemId>| id.as_ref() == Some(&item.id);
        let ItemBody::Subagent {
            task,
            result,
            agent,
            ..
        } = &item.body
        else {
            return false;
        };
        if let Some(task) = task {
            return self.task_id.as_ref() == Some(task);
        }
        let own_result = result.is_some() && agent.report.is_none();
        match self.report.map(|r| &r.body) {
            Some(ItemBody::SubagentReport {
                launch: Some(launch),
                ..
            }) => launch == &item.id,
            Some(ItemBody::SubagentReport { launch: None, .. }) if own_result => false,
            _ => self.task.is_some_and(|t| named(&t.item)),
        }
    }
}

/// The task subagent launch `item` names. A detached child's is its
/// call's ([`ChildWork::task`]), once `live` tells of its work.
fn launch_task(item: &Item, live: Option<&LiveState>) -> Option<TaskId> {
    let ItemBody::Subagent { task, agent, .. } = &item.body else {
        return None;
    };
    if let Some(task) = task {
        return Some(task.clone());
    }
    let call = agent.call.as_deref().filter(|_| agent.detached)?;
    let child = (live?.children.iter()).find(|c| c.call == call)?;
    Some(child.task())
}

/// Every subagent's parts, from `live` and `main`. A subagent is its
/// task; a launch item not yet told its task joins the task or report
/// that names it, and stays by itself until one does.
fn join<'a>(
    live: Option<&'a LiveState>,
    main: impl IntoIterator<Item = &'a TimelineRow>,
) -> Vec<Parts<'a>> {
    let mut parts: Vec<Parts<'a>> = Vec::new();
    let mut by_task: std::collections::HashMap<TaskId, usize> = Default::default();
    let mut at = |parts: &mut Vec<Parts<'a>>, task: &TaskId| {
        *by_task.entry(task.clone()).or_insert_with(|| {
            parts.push(Parts {
                task_id: Some(task.clone()),
                ..Parts::default()
            });
            parts.len() - 1
        })
    };
    let mut untold: Vec<&'a Item> = Vec::new();
    for row in main {
        match &row.item.body {
            ItemBody::Subagent { .. } => match launch_task(&row.item, live) {
                Some(task) => {
                    let ix = at(&mut parts, &task);
                    parts[ix].launch = Some(&row.item);
                }
                None => untold.push(&row.item),
            },
            ItemBody::SubagentReport { task, .. } => {
                let ix = at(&mut parts, task);
                parts[ix].report = Some(&row.item);
            }
            _ => {}
        }
    }
    for task in live.into_iter().flat_map(|l| &l.tasks) {
        if task.is_own_subagent() {
            let ix = at(&mut parts, &task.id);
            parts[ix].task = Some(task);
        }
    }
    for item in untold {
        match (parts.iter_mut()).find(|p| p.launch.is_none() && p.claims(item)) {
            Some(part) => part.launch = Some(item),
            None => parts.push(Parts {
                launch: Some(item),
                ..Parts::default()
            }),
        }
    }
    parts
}

/// The action that stops subagent `task` of `session`, where the harness
/// can stop one and it is at work in the running run.
pub fn stop_action(
    session: SessionId,
    harness: Harness,
    live: &LiveState,
    task: &TaskId,
) -> Option<Action> {
    if !harness.stops_subagents() {
        return None;
    }
    let RunState::Running { run } = live.run else {
        return None;
    };
    let t = live.task(task)?;
    (t.kind == TaskKind::Subagent && t.status == TaskStatus::Running).then(|| Action::StopTask {
        session,
        run,
        task: task.clone(),
    })
}

/// Sends `action`, a [`stop_action`] of subagent `task` of `session`,
/// through `actions`, which marks it busy until chasmd answers; nothing
/// where a stop of it is on its way.
pub fn dispatch_stop(
    actions: &gpui::Entity<crate::actions::Actions>,
    session: SessionId,
    task: &TaskId,
    action: Action,
    cx: &mut gpui::App,
) -> bool {
    let busy = crate::actions::Busy::Stop(session, task.clone());
    actions
        .update(cx, |a, cx| a.act(busy, action, cx))
        .is_some()
}

/// Whether a stop of subagent `task` of `session` is on its way.
pub fn stopping(actions: &crate::actions::Actions, session: SessionId, task: &TaskId) -> bool {
    actions.is_busy(&crate::actions::Busy::Stop(session, task.clone()))
}

#[cfg(test)]
mod tests;
