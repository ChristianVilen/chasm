//! What the user changed of an automation and hasn't saved: plain data,
//! which the editor ([`super::automation_editor`]) draws and
//! [`crate::kept`] keeps over a restart.

use chasm_model::{ActionId, AgentMode, Harness};
use chasm_protocol::{
    AutomationChange, AutomationDetail, AutomationId, AutomationPlace, AutomationRow, ProjectId,
    Repeat,
};
use serde::{Deserialize, Serialize};

use crate::hosts::HostId;

/// The agent of its runs. What isn't chosen follows the machine's settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Agent {
    pub harness: Harness,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub mode: Option<AgentMode>,
}

/// What can be changed of an automation. The agent is one part: its model,
/// effort and mode belong to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    Name,
    Schedule,
    Machine,
    Project,
    Place,
    Agent,
    Prompt,
}

impl Part {
    const ALL: [Self; 7] = [
        Self::Name,
        Self::Schedule,
        Self::Machine,
        Self::Project,
        Self::Place,
        Self::Agent,
        Self::Prompt,
    ];

    pub(crate) fn word(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Schedule => "schedule",
            Self::Machine => "machine",
            Self::Project => "project",
            Self::Place => "working copy",
            Self::Agent => "agent",
            Self::Prompt => "prompt",
        }
    }
}

/// `parts` in a sentence: "name, schedule and prompt".
pub(crate) fn words(parts: &[Part]) -> String {
    let words: Vec<&str> = parts.iter().map(|p| p.word()).collect();
    match words.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        Some((last, _)) => (*last).to_owned(),
        None => String::new(),
    }
}

/// An automation as chasmd has it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Saved {
    name: String,
    prompt: String,
    repeat: Repeat,
    project: ProjectId,
    place: AutomationPlace,
    agent: Agent,
}

impl Saved {
    fn of(row: &AutomationRow, prompt: &str) -> Self {
        Self {
            name: row.name.clone(),
            // As the editor holds it.
            prompt: prompt.replace("\r\n", "\n").replace('\r', "\n"),
            repeat: row.repeat.clone(),
            project: row.project.clone(),
            place: row.place,
            agent: Agent {
                harness: row.harness,
                model: row.model.clone(),
                effort: row.effort.clone(),
                mode: Some(row.mode),
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Draft {
    pub id: AutomationId,
    /// The action that wrote what it was changed from.
    rev: ActionId,
    base: Saved,
    pub name: String,
    pub prompt: String,
    pub schedule: Schedule,
    /// The machine it is to move to, whose the project and agent are then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<HostId>,
    pub project: ProjectId,
    pub place: AutomationPlace,
    pub agent: Agent,
}

/// What a change made elsewhere did to a draft.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Elsewhere {
    /// What the draft took over, as the user hadn't changed it.
    pub taken: Vec<Part>,
    /// What the user changed too: theirs stays in the draft.
    pub kept: Vec<Part>,
}

impl Draft {
    pub(crate) fn new(detail: &AutomationDetail) -> Self {
        let base = Saved::of(&detail.row, &detail.prompt);
        Self {
            id: detail.row.id.clone(),
            rev: detail.row.rev,
            name: base.name.clone(),
            prompt: base.prompt.clone(),
            schedule: Schedule::of(&base.repeat),
            to: None,
            project: base.project.clone(),
            place: base.place,
            agent: base.agent.clone(),
            base,
        }
    }

    pub(crate) fn rev(&self) -> ActionId {
        self.rev
    }

    /// Its name as chasmd has it.
    pub(crate) fn saved_name(&self) -> &str {
        &self.base.name
    }

    pub(crate) fn saved_prompt(&self) -> &str {
        &self.base.prompt
    }

    pub(crate) fn changes(&self, part: Part) -> bool {
        match part {
            Part::Name => self.name.trim() != self.base.name,
            Part::Schedule => !(self.schedule.repeat())
                .is_ok_and(|repeat| same_schedule(&repeat, &self.base.repeat)),
            Part::Machine => self.to.is_some(),
            Part::Project => self.to.is_some() || self.project != self.base.project,
            Part::Place => self.place != self.base.place,
            Part::Agent => self.agent != self.base.agent,
            Part::Prompt => self.prompt != self.base.prompt,
        }
    }

    pub(crate) fn dirty(&self) -> bool {
        Part::ALL.into_iter().any(|part| self.changes(part))
    }

    pub(crate) fn reschedules(&self) -> bool {
        self.changes(Part::Schedule)
    }

    /// Chooses the machine to move to, or with `None` to stay, and the
    /// project there; on its own it is again the one saved.
    pub(crate) fn choose_machine(&mut self, to: Option<HostId>, project: Option<ProjectId>) {
        self.project = match &to {
            // None chosen, until the user does.
            Some(_) => project.unwrap_or_else(|| ProjectId(String::new())),
            None => self.base.project.clone(),
        };
        self.to = to;
    }

    /// Its agent on `harness`: another has its own defaults for the model and
    /// effort, and the mode if it has that; the one saved is as it was saved.
    pub(crate) fn agent_on(&self, harness: Harness) -> Agent {
        if harness == self.agent.harness {
            return self.agent.clone();
        }
        if harness == self.base.agent.harness {
            return self.base.agent.clone();
        }
        let has = |mode: &AgentMode| harness.modes().contains(mode);
        Agent {
            harness,
            model: None,
            effort: None,
            mode: self.agent.mode.filter(has),
        }
    }

    /// Why it can't be saved as it is.
    pub(crate) fn problem(&self) -> Option<String> {
        if self.name.trim().is_empty() {
            return Some("Give it a name.".into());
        }
        // The schedule's own row says what is wrong with it.
        if self.schedule.repeat().is_err() {
            return Some("The schedule needs a look first.".into());
        }
        if self.project.0.is_empty() {
            return Some("Choose a project.".into());
        }
        (self.prompt.trim().is_empty()).then(|| "The prompt is empty.".into())
    }

    /// What to ask chasmd to change: only what differs, as saying the
    /// schedule again starts it anew.
    pub(crate) fn change(&self) -> Option<AutomationChange> {
        if self.problem().is_some() || !self.dirty() {
            return None;
        }
        let mut change = AutomationChange::default();
        for part in Part::ALL.into_iter().filter(|part| self.changes(*part)) {
            match part {
                Part::Name => change.name = Some(self.name.trim().to_owned()),
                Part::Schedule => change.repeat = self.schedule.repeat().ok(),
                // What moves it says where to.
                Part::Machine => {}
                Part::Project => change.project = Some(self.project.clone()),
                Part::Place => change.place = Some(self.place),
                Part::Prompt => change.prompt = Some(self.prompt.clone()),
                Part::Agent => {
                    let (now, was) = (&self.agent, &self.base.agent);
                    if now.harness != was.harness {
                        change.harness = Some(now.harness);
                        change.mode = now.mode;
                        change.model = now.model.clone();
                        change.effort = now.effort.clone();
                        continue;
                    }
                    change.mode = now.mode.filter(|_| now.mode != was.mode);
                    // An empty one gives the default back.
                    let changed = |now: &Option<String>, was: &Option<String>| {
                        (now != was).then(|| now.clone().unwrap_or_default())
                    };
                    change.model = changed(&now.model, &was.model);
                    change.effort = changed(&now.effort, &was.effort);
                }
            }
        }
        Some(change)
    }

    /// chasmd saved `sent`, the draft as it was then, as `row`. What was
    /// typed since stays.
    pub(crate) fn saved(&mut self, sent: &Self, row: &AutomationRow) {
        let was = std::mem::replace(self, sent.clone());
        self.base = Saved::of(row, &sent.prompt);
        self.rev = row.rev;
        self.reset();
        if was.name != sent.name {
            self.name = was.name;
        }
        if was.schedule != sent.schedule {
            self.schedule = was.schedule;
        }
        if (&was.to, &was.project) != (&sent.to, &sent.project) {
            self.to = was.to;
            self.project = was.project;
        }
        if was.place != sent.place {
            self.place = was.place;
        }
        if was.agent != sent.agent {
            self.agent = was.agent;
        }
        if was.prompt != sent.prompt {
            self.prompt = was.prompt;
        }
    }

    /// Makes it the automation as saved.
    fn reset(&mut self) {
        for part in Part::ALL {
            self.take(part);
        }
    }

    fn take(&mut self, part: Part) {
        let base = &self.base;
        match part {
            Part::Name => self.name = base.name.clone(),
            Part::Schedule => self.schedule = Schedule::of(&base.repeat),
            Part::Machine => self.to = None,
            // That of another machine stays with it.
            Part::Project if self.to.is_some() => {}
            Part::Project => self.project = base.project.clone(),
            Part::Place => self.place = base.place,
            Part::Agent => self.agent = base.agent.clone(),
            Part::Prompt => self.prompt = base.prompt.clone(),
        }
    }

    /// Someone else saved `detail` meanwhile: what the user didn't change
    /// follows it, and the rest stays as the user has it, to be saved over
    /// theirs.
    pub(crate) fn rebase(&mut self, detail: &AutomationDetail) -> Elsewhere {
        let mine: Vec<Part> = (Part::ALL.into_iter())
            .filter(|part| self.changes(*part))
            .collect();
        let theirs = Saved::of(&detail.row, &detail.prompt);
        let before = std::mem::replace(&mut self.base, theirs);
        self.rev = detail.row.rev;
        // What they changed: the draft as it was saved before, against
        // what is saved now.
        let mut unedited = self.clone();
        unedited.name = before.name;
        unedited.prompt = before.prompt;
        unedited.schedule = Schedule::of(&before.repeat);
        unedited.to = None;
        unedited.project = before.project;
        unedited.place = before.place;
        unedited.agent = before.agent;
        let mut elsewhere = Elsewhere::default();
        for part in Part::ALL {
            if !mine.contains(&part) {
                self.take(part);
                if unedited.changes(part) {
                    elsewhere.taken.push(part);
                }
            } else if unedited.changes(part) && self.changes(part) {
                elsewhere.kept.push(part);
            }
        }
        elsewhere
    }
}

fn same_schedule(a: &Repeat, b: &Repeat) -> bool {
    a == b || Schedule::of(a).repeat() == Schedule::of(b).repeat()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Kind {
    Daily,
    Weekdays,
    Weekly,
    Interval,
    Cron,
}

impl Kind {
    pub(crate) const ALL: [(Self, &'static str); 5] = [
        (Self::Daily, "Every day"),
        (Self::Weekdays, "Weekdays"),
        (Self::Weekly, "Weekly"),
        (Self::Interval, "Interval"),
        (Self::Cron, "Cron"),
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Unit {
    Seconds,
    Minutes,
    Hours,
    Days,
}

impl Unit {
    fn ms(self) -> u64 {
        match self {
            Self::Seconds => 1_000,
            Self::Minutes => 60_000,
            Self::Hours => 3_600_000,
            Self::Days => 86_400_000,
        }
    }

    pub(crate) fn word(self) -> &'static str {
        match self {
            Self::Seconds => "seconds",
            Self::Minutes => "minutes",
            Self::Hours => "hours",
            Self::Days => "days",
        }
    }
}

/// The shortest interval chasmd takes.
const MIN_EVERY_MS: u64 = 60_000;

/// A schedule as its fields hold it, each kind's for when it is chosen.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Schedule {
    pub kind: Kind,
    /// The time of day, as typed.
    pub time: String,
    /// The days of [`Kind::Weekly`], Monday first.
    pub days: [bool; 7],
    /// The interval's number, as typed.
    pub every: String,
    pub unit: Unit,
    /// The cron expression, as typed.
    pub cron: String,
}

const WEEKDAYS: [bool; 7] = [true, true, true, true, true, false, false];
const EVERY_DAY: [bool; 7] = [true; 7];

impl Schedule {
    pub(crate) fn of(repeat: &Repeat) -> Self {
        let mut form = Self {
            kind: Kind::Cron,
            time: "9:00".into(),
            days: [true, false, false, false, false, false, false],
            every: "1".into(),
            unit: Unit::Hours,
            cron: "0 9 * * *".into(),
        };
        match repeat {
            Repeat::Every { every_ms } => {
                form.kind = Kind::Interval;
                let units = [Unit::Days, Unit::Hours, Unit::Minutes];
                form.unit = (units.into_iter())
                    .find(|u| *every_ms >= u.ms() && every_ms.is_multiple_of(u.ms()))
                    .unwrap_or(Unit::Seconds);
                form.every = (every_ms / form.unit.ms()).to_string();
            }
            Repeat::Cron { cron } => {
                form.cron = cron.clone();
                if let Some((hour, minute, days)) = days_at(cron) {
                    form.time = format!("{hour}:{minute:02}");
                    form.kind = match days {
                        EVERY_DAY => Kind::Daily,
                        WEEKDAYS => Kind::Weekdays,
                        _ => Kind::Weekly,
                    };
                    if form.kind != Kind::Daily {
                        form.days = days;
                    }
                }
            }
        }
        form
    }

    /// Goes over to `kind`, whose fields take what the others say where
    /// they can.
    pub(crate) fn choose(&mut self, kind: Kind) {
        if kind == self.kind {
            return;
        }
        if kind == Kind::Cron
            && let Ok(Repeat::Cron { cron }) = self.repeat()
        {
            self.cron = cron;
        }
        match self.kind {
            Kind::Weekdays => self.days = WEEKDAYS,
            Kind::Cron => {
                if let Some((hour, minute, days)) = days_at(&self.cron) {
                    self.time = format!("{hour}:{minute:02}");
                    self.days = days;
                }
            }
            _ => {}
        }
        self.kind = kind;
    }

    /// The schedule it says, or what is wrong with it.
    pub(crate) fn repeat(&self) -> Result<Repeat, String> {
        let days = match self.kind {
            Kind::Interval => {
                let every_ms = (self.every.trim().parse::<u64>().ok())
                    .and_then(|n| n.checked_mul(self.unit.ms()))
                    .filter(|ms| *ms > 0 && i64::try_from(*ms).is_ok())
                    .ok_or("Type how many, such as 2.")?;
                if every_ms < MIN_EVERY_MS {
                    return Err("It can't run more than once a minute.".into());
                }
                return Ok(Repeat::Every { every_ms });
            }
            Kind::Cron => {
                let cron = self.cron.split_whitespace().collect::<Vec<_>>().join(" ");
                return match chasm_protocol::parse_cron(&cron) {
                    Ok(_) => Ok(Repeat::Cron { cron }),
                    Err(why) if why.contains("never matches") => {
                        Err("No date has that day and month.".into())
                    }
                    Err(_) => Err(match chasm_protocol::cron_fault(&cron) {
                        Some(fault) => format!("{}.", crate::fmt::capitalised(&fault)),
                        None => {
                            "Type five fields, such as “0 9 * * 1-5” for weekdays at 9:00.".into()
                        }
                    }),
                };
            }
            Kind::Daily => "*".to_owned(),
            Kind::Weekdays => "1-5".to_owned(),
            Kind::Weekly if self.days == EVERY_DAY => "*".to_owned(),
            Kind::Weekly if self.days == WEEKDAYS => "1-5".to_owned(),
            Kind::Weekly => {
                let days: Vec<String> = (self.days.iter().enumerate())
                    .filter(|(_, on)| **on)
                    .map(|(day, _)| ((day + 1) % 7).to_string())
                    .collect();
                if days.is_empty() {
                    return Err("Pick at least one day.".into());
                }
                days.join(",")
            }
        };
        let (hour, minute) = clock_time(&self.time).ok_or("Type a time, such as 9:00 or 17:30.")?;
        Ok(Repeat::Cron {
            cron: format!("{minute} {hour} * * {days}"),
        })
    }
}

/// A time of day as typed: "9", "9:00", "17.30".
fn clock_time(typed: &str) -> Option<(u32, u32)> {
    let typed = typed.trim();
    let (hour, minute) = typed.split_once([':', '.']).unwrap_or((typed, "00"));
    let digits =
        |s: &str, most| (1..=most).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(hour, 2) || !digits(minute, 2) || minute.len() != 2 {
        return None;
    }
    let (hour, minute) = (hour.parse().ok()?, minute.parse().ok()?);
    (hour < 24 && minute < 60).then_some((hour, minute))
}

/// The hour, minute and days, Monday first, of an expression that names one
/// time on days of the week.
fn days_at(cron: &str) -> Option<(u32, u32, [bool; 7])> {
    const NAMES: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
    chasm_protocol::parse_cron(cron).ok()?;
    let fields: Vec<&str> = cron.split_whitespace().collect();
    let [minute, hour, "*", "*", week] = fields.as_slice() else {
        return None;
    };
    let (hour, minute) = (hour.parse().ok()?, minute.parse().ok()?);
    if *week == "*" {
        return Some((hour, minute, EVERY_DAY));
    }
    let day = |s: &str| {
        let named = NAMES.iter().position(|n| s.eq_ignore_ascii_case(n));
        named.or_else(|| s.parse().ok().filter(|n| *n <= 7))
    };
    let mut days = [false; 7];
    for part in week.split(',') {
        let (from, to) = part.split_once('-').unwrap_or((part, part));
        let (from, to) = (day(from)?, day(to)?);
        if to < from {
            return None;
        }
        for d in from..=to {
            days[(d + 6) % 7] = true;
        }
    }
    Some((hour, minute, days))
}

#[cfg(test)]
mod tests {
    use chasm_model::Harness;

    use super::*;

    fn cron(cron: &str) -> Repeat {
        Repeat::Cron { cron: cron.into() }
    }

    fn detail(rev: u128) -> AutomationDetail {
        AutomationDetail {
            row: AutomationRow {
                id: AutomationId(ulid::Ulid(1).to_string()),
                name: "Daily check".into(),
                project: ProjectId("p".into()),
                profile: None,
                place: AutomationPlace::Checkout,
                repeat: cron("0 9 * * *"),
                harness: Harness::Claude,
                mode: AgentMode::Auto,
                model: Some("opus".into()),
                effort: Some("low".into()),
                created_ms: 0,
                rev: ActionId(ulid::Ulid(rev)),
                next_ms: None,
                utc_offset_s: None,
                paused: None,
                failing: None,
                latest: None,
                waiting: Vec::new(),
                finding: None,
                runs_rev: 0,
                notices: Vec::new(),
            },
            prompt: "Look at the log.\r\nSay what is new.".into(),
            runs: Vec::new(),
            more: false,
        }
    }

    #[test]
    fn schedules_come_back_from_their_fields_as_they_were() {
        for (repeat, kind) in [
            (cron("0 9 * * *"), Kind::Daily),
            (cron("30 17 * * 1-5"), Kind::Weekdays),
            (cron("0 8 * * 1,4"), Kind::Weekly),
            (cron("0 8 * * 0"), Kind::Weekly),
            (cron("0 9 1 * *"), Kind::Cron),
            (cron("*/15 * * * *"), Kind::Cron),
            (cron("@daily"), Kind::Cron),
            (
                Repeat::Every {
                    every_ms: 5_400_000,
                },
                Kind::Interval,
            ),
            (Repeat::Every { every_ms: 90_000 }, Kind::Interval),
        ] {
            let form = Schedule::of(&repeat);
            assert_eq!((form.kind, form.repeat()), (kind, Ok(repeat)));
        }
        // The same days in other words are the same schedule.
        assert!(same_schedule(
            &cron("0 9 * * 1,2,3,4,5"),
            &cron("0 9 * * MON-FRI")
        ));
        assert!(same_schedule(&cron("0 9 * * 0-6"), &cron("0 9 * * *")));
        assert!(!same_schedule(&cron("0 9 * * *"), &cron("0 8 * * *")));
    }

    #[test]
    fn only_what_differs_is_sent() {
        let mut draft = Draft::new(&detail(1));
        assert!(!draft.dirty() && draft.change().is_none());
        draft.name = "Daily check ".into();
        draft.schedule.choose(Kind::Cron);
        assert!(!draft.dirty());

        draft.schedule.choose(Kind::Daily);
        draft.schedule.time = "8:00".into();
        draft.agent.effort = None;
        let change = AutomationChange {
            repeat: Some(cron("0 8 * * *")),
            effort: Some(String::new()),
            ..Default::default()
        };
        assert_eq!(draft.change(), Some(change));
        draft.prompt = " \n".into();
        assert_eq!(draft.change(), None);
        assert!(draft.problem().is_some());
    }

    #[test]
    fn another_harness_starts_with_its_own_model_and_effort() {
        let mut draft = Draft::new(&detail(1));
        draft.agent = draft.agent_on(Harness::Codex);
        assert_eq!((&draft.agent.model, &draft.agent.effort), (&None, &None));
        let change = draft.change().unwrap();
        assert_eq!(change.harness, Some(Harness::Codex));
        assert_eq!((change.model, change.effort), (None, None));
        draft.agent = draft.agent_on(Harness::Claude);
        assert!(!draft.dirty());
    }

    #[test]
    fn a_change_from_elsewhere_keeps_what_the_user_changed() {
        let mut draft = Draft::new(&detail(1));
        draft.schedule.time = "8:00".into();
        draft.prompt.push_str(" Be short.");
        let mut theirs = detail(2);
        theirs.row.name = "Morning check".into();
        theirs.row.repeat = cron("0 7 * * *");
        let elsewhere = draft.rebase(&theirs);
        assert_eq!(elsewhere.taken, [Part::Name]);
        assert_eq!(elsewhere.kept, [Part::Schedule]);
        assert_eq!(draft.name, "Morning check");
        assert_eq!(draft.rev(), theirs.row.rev);
        let change = draft.change().unwrap();
        assert_eq!(change.repeat, Some(cron("0 8 * * *")));
        assert!(change.name.is_none() && change.prompt.is_some());

        // The same change made there leaves nothing to say.
        theirs.row.repeat = cron("0 8 * * *");
        theirs.row.rev = ActionId(ulid::Ulid(3));
        assert_eq!(draft.rebase(&theirs), Elsewhere::default());
        assert!(draft.change().unwrap().repeat.is_none());
        {
            let mut draft = Draft::new(&detail(1));
            draft.agent = draft.agent_on(Harness::Codex);
            let mut theirs = detail(2);
            theirs.row.harness = Harness::Codex;
            theirs.row.model = Some("gpt-6.2-astra".into());
            theirs.row.effort = None;
            draft.rebase(&theirs);
            assert_eq!(draft.change().unwrap().model.as_deref(), Some(""));
        }
    }

    #[test]
    fn what_is_typed_while_it_is_saved_stays() {
        let mut draft = Draft::new(&detail(1));
        draft.schedule.time = "8".into();
        let sent = draft.clone();
        draft.prompt.push_str(" Be short.");
        let mut row = detail(2).row;
        row.repeat = cron("0 8 * * *");
        draft.saved(&sent, &row);
        let change = draft.change().unwrap();
        assert_eq!(draft.rev(), row.rev);
        assert!(change.repeat.is_none() && change.prompt.is_some());
    }
}
