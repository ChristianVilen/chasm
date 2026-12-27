//! What the usage page shows, worked out of a [`UsageReport`]: what each
//! agent, project or model used by day, and the chats, workers with the
//! lead they worked for.

use std::collections::{HashMap, HashSet};

use chasm_protocol::{ChatUsage, Harness, ProjectId, SessionId, UsageChat, UsageReport, UsageUse};

use crate::harness;
use crate::search;
use crate::sidebar::SidebarModel;
use crate::sidebar::model::ProjectGroup;

/// What the bars and the table beside them are split by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Split {
    Agent,
    Project,
    Model,
}

impl Split {
    pub fn label(self) -> &'static str {
        match self {
            Self::Agent => "Agent",
            Self::Project => "Project",
            Self::Model => "Model",
        }
    }
}

/// Tokens and what they cost, added up.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sum {
    /// Input not read from the cache.
    pub input: u64,
    pub cached: u64,
    pub output: u64,
    pub cost: Option<f64>,
    /// The cost of some of them isn't known.
    pub(super) unpriced: bool,
    /// Some of the cost is worked out from a list of prices.
    pub listed: bool,
    /// The part of the weekly limit, in points, where it is split.
    pub limit: Option<f64>,
}

impl Sum {
    pub fn new_tokens(&self) -> u64 {
        self.input + self.output
    }

    /// The cost is less than all of it.
    pub fn partial(&self) -> bool {
        self.cost.is_some() && self.unpriced
    }

    pub fn is_empty(&self) -> bool {
        self.new_tokens() + self.cached == 0 && self.limit.unwrap_or(0.) <= 0.
    }

    fn of(used: &UsageUse) -> Self {
        Self {
            input: used.input,
            cached: used.cached,
            output: used.output,
            cost: used.cost_usd,
            unpriced: used.cost_partial
                || used.cost_usd.is_none() && used.input + used.cached + used.output > 0,
            listed: used.cost_listed,
            limit: used.limit,
        }
    }

    fn add(&mut self, other: &Self) {
        let sum = |a: Option<f64>, b: Option<f64>| match (a, b) {
            (None, None) => None,
            (a, b) => Some(a.unwrap_or(0.) + b.unwrap_or(0.)),
        };
        self.input += other.input;
        self.cached += other.cached;
        self.output += other.output;
        self.cost = sum(self.cost, other.cost);
        self.unpriced |= other.unpriced;
        self.listed |= other.listed;
        self.limit = sum(self.limit, other.limit);
    }

    /// As the context meter's popover tells what a chat used.
    pub fn usage(&self) -> ChatUsage {
        ChatUsage {
            input: self.input + self.cached,
            cached: self.cached,
            output: self.output,
            cost_usd: self.cost,
            cost_partial: self.partial(),
            continued: false,
        }
    }

    /// What it is ranked by: its part of the limit where that is `split`,
    /// else its new tokens.
    pub fn score(&self, split: bool) -> f64 {
        match split {
            true => self.limit.unwrap_or(0.),
            false => self.new_tokens() as f64,
        }
    }
}

/// What a series of the chart is of. A colour belongs to it, whatever else
/// shows.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Of {
    Agent(Harness),
    Project(String),
    Model(String),
    /// All that have no series of their own.
    Rest,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Series {
    pub of: Of,
    pub name: String,
    pub sum: Sum,
    /// For each of the report's days.
    pub days: Vec<Sum>,
    pub chats: usize,
    /// It may be fewer: of some chats only what they used together is known.
    pub at_most: bool,
}

/// A session as it stays the same from one report to the next.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ChatKey {
    Chasm(SessionId),
    Outside(Harness, String),
    /// Several that aren't listed by themselves, by their place in the
    /// report.
    Together(u32),
}

impl ChatKey {
    fn of(at: usize, chat: &UsageChat) -> Self {
        match chat.session {
            _ if chat.together.is_some() => Self::Together(at as u32),
            Some(id) => Self::Chasm(id),
            None => Self::Outside(chat.harness, chat.native_id.clone().unwrap_or_default()),
        }
    }
}

/// Whether a chat can be opened, or why not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opens {
    Yes,
    /// The user deleted it.
    Deleted,
    /// Its log is gone.
    Gone,
    /// It is several chats.
    Together,
}

/// What a chat used, without its workers, or several chats together.
#[derive(Clone, Debug, PartialEq)]
pub struct Chat {
    pub key: ChatKey,
    pub opens: Opens,
    /// How many chats it is.
    pub count: usize,
    pub harness: Harness,
    pub title: String,
    pub project: String,
    pub sum: Sum,
    pub models: Vec<String>,
    pub last_ms: i64,
    /// All the session used, when part of it is outside the range.
    pub whole: Option<ChatUsage>,
}

/// A chat with the workers it leads.
#[derive(Clone, Debug, PartialEq)]
pub struct Led {
    pub chat: Chat,
    /// With its workers'.
    pub sum: Sum,
    pub last_ms: i64,
    /// The one that used the most first, those that aren't listed by
    /// themselves last.
    pub workers: Vec<Chat>,
}

impl Led {
    pub fn worker_count(&self) -> usize {
        self.workers.iter().map(|w| w.count).sum()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Figures {
    pub total: Sum,
    pub days: Vec<Sum>,
    /// The one that used the most first, the rest folded into the last.
    pub series: Vec<Series>,
    /// The one that used the most first, those that aren't listed by
    /// themselves last.
    pub chats: Vec<Led>,
    /// The chats' parts of the limit are known.
    pub split_limit: bool,
}

/// The series that show by themselves when there are more than one beyond
/// them.
const SHOWN: usize = 5;

pub fn figures(
    report: &UsageReport,
    model: &SidebarModel,
    split: Split,
    workers_with_lead: bool,
    title: impl Fn(&str) -> String,
) -> Figures {
    let split_limit = report.limit.is_some() && report.uses.iter().any(|u| u.limit.is_some());
    let places = places(report, model);
    let chats = chats(report, model, &places, &title);
    let mut out = Figures {
        days: vec![Sum::default(); report.days.len()],
        split_limit,
        ..Figures::default()
    };
    // Of several chats together, each may have used only some of the models.
    let mut models: HashMap<u32, HashSet<u32>> = HashMap::new();
    if split == Split::Model {
        for used in &report.uses {
            models.entry(used.chat).or_default().insert(used.model);
        }
    }
    let count_all = |by: &[u32]| {
        let counts = || by.iter().map(|at| (at, count(&report.chats[*at as usize])));
        let at_most = counts().any(|(at, n)| n > 1 && models.get(at).is_some_and(|m| m.len() > 1));
        (counts().map(|(_, n)| n).sum(), at_most)
    };
    let mut series: HashMap<Of, (Series, Vec<u32>)> = HashMap::new();
    for used in &report.uses {
        let (Some(chat), Some(day)) = (
            report.chats.get(used.chat as usize),
            out.days.get_mut(used.day as usize),
        ) else {
            continue;
        };
        let sum = Sum::of(used);
        out.total.add(&sum);
        day.add(&sum);
        let (of, name) = match split {
            Split::Agent => (
                Of::Agent(chat.harness),
                harness::short_name(chat.harness).to_owned(),
            ),
            Split::Project => {
                let (id, name) = places[used.chat as usize].clone();
                (Of::Project(id), name)
            }
            Split::Model => {
                let id = report.models.get(used.model as usize).cloned();
                let id = id.unwrap_or_default();
                let name = model_name(&id);
                (Of::Model(name.clone()), name)
            }
        };
        let (series, by) = series.entry(of.clone()).or_insert_with(|| {
            let days = vec![Sum::default(); report.days.len()];
            let series = Series {
                of,
                name,
                sum: Sum::default(),
                days,
                chats: 0,
                at_most: false,
            };
            (series, Vec::new())
        });
        series.sum.add(&sum);
        series.days[used.day as usize].add(&sum);
        by.push(used.chat);
    }
    out.series = fold(
        (series.into_values())
            .map(|(mut series, mut by)| {
                by.sort_unstable();
                by.dedup();
                (series.chats, series.at_most) = count_all(&by);
                (series, by)
            })
            .collect(),
        split_limit,
        count_all,
    );
    out.chats = match workers_with_lead {
        true => led(report, chats),
        false => (chats.into_iter())
            .map(|chat| Led {
                sum: chat.sum,
                last_ms: chat.last_ms,
                chat,
                workers: Vec::new(),
            })
            .collect(),
    };
    out.chats.retain(|c| !c.sum.is_empty());
    let together = |chat: &Chat| chat.opens == Opens::Together;
    out.chats.sort_by(|a, b| {
        (together(&a.chat).cmp(&together(&b.chat)))
            .then(rank(&a.sum, &b.sum, split_limit))
            .then(b.last_ms.cmp(&a.last_ms))
    });
    for led in &mut out.chats {
        led.workers.retain(|c| !c.sum.is_empty());
        (led.workers).sort_by(|a, b| {
            (together(a).cmp(&together(b))).then(rank(&a.sum, &b.sum, split_limit))
        });
    }
    out
}

/// How many chats a line of the report is.
fn count(chat: &UsageChat) -> usize {
    chat.together.unwrap_or(1) as usize
}

fn rank(a: &Sum, b: &Sum, split_limit: bool) -> std::cmp::Ordering {
    (b.score(split_limit).total_cmp(&a.score(split_limit)))
        .then(b.new_tokens().cmp(&a.new_tokens()))
}

/// `all` in order, those after the first few as one if there are several.
/// `count` tells how many chats those at some places in the report are.
fn fold(
    mut all: Vec<(Series, Vec<u32>)>,
    split_limit: bool,
    count: impl Fn(&[u32]) -> (usize, bool),
) -> Vec<Series> {
    all.retain(|(s, _)| !s.sum.is_empty());
    all.sort_by(|(a, _), (b, _)| {
        rank(&a.sum, &b.sum, split_limit).then_with(|| a.name.cmp(&b.name))
    });
    let rest = match all.len() > SHOWN + 1 {
        true => all.split_off(SHOWN),
        false => Vec::new(),
    };
    let mut out: Vec<Series> = all.into_iter().map(|(s, _)| s).collect();
    if let Some((first, _)) = rest.first() {
        let mut folded = Series {
            of: Of::Rest,
            name: format!("{} more", rest.len()),
            sum: Sum::default(),
            days: vec![Sum::default(); first.days.len()],
            chats: 0,
            at_most: false,
        };
        let mut chats: Vec<u32> = Vec::new();
        for (series, by) in &rest {
            folded.sum.add(&series.sum);
            for (day, sum) in folded.days.iter_mut().zip(&series.days) {
                day.add(sum);
            }
            chats.extend(by);
        }
        chats.sort_unstable();
        chats.dedup();
        (folded.chats, folded.at_most) = count(&chats);
        out.push(folded);
    }
    out
}

/// Each of the report's chats with what it used itself. Several added up are
/// all in the first of their agent, project and lead, and the others are
/// empty: the report has them by folder, and a project can have more than one.
fn chats(
    report: &UsageReport,
    model: &SidebarModel,
    places: &[(String, String)],
    title: &impl Fn(&str) -> String,
) -> Vec<Chat> {
    let mut out: Vec<Chat> = (report.chats.iter().zip(places).enumerate())
        .map(|(at, (chat, (_, project)))| {
            let opens = match chat {
                c if c.together.is_some() => Opens::Together,
                c if c.deleted => Opens::Deleted,
                c if c.gone => Opens::Gone,
                _ => Opens::Yes,
            };
            let row = chat.session.and_then(|id| model.agent(id));
            let named = row.map(|r| r.title.as_str()).unwrap_or(&chat.title);
            Chat {
                key: ChatKey::of(at, chat),
                opens,
                count: count(chat),
                harness: chat.harness,
                title: match named.trim() {
                    _ if opens == Opens::Together => counted(count(chat), "other chat"),
                    _ if opens == Opens::Deleted => "Deleted chat".to_owned(),
                    "" => format!("Untitled {} chat", harness::short_name(chat.harness)),
                    named => title(named),
                },
                project: project.clone(),
                sum: Sum::default(),
                models: Vec::new(),
                last_ms: chat.last_ms,
                whole: chat.whole.clone(),
            }
        })
        .collect();
    for used in &report.uses {
        if let Some(chat) = out.get_mut(used.chat as usize) {
            chat.sum.add(&Sum::of(used));
            if let Some(id) = report.models.get(used.model as usize) {
                let name = model_name(id);
                if !chat.models.contains(&name) {
                    chat.models.push(name);
                }
            }
        }
    }
    let mut firsts = HashMap::new();
    for (at, (chat, (project, _))) in report.chats.iter().zip(places).enumerate() {
        if chat.together.is_none() || out[at].sum.is_empty() {
            continue;
        }
        let first = *(firsts.entry((chat.harness, project, chat.lead))).or_insert(at);
        if first == at {
            continue;
        }
        let sum = std::mem::take(&mut out[at].sum);
        let models = std::mem::take(&mut out[at].models);
        let (count, last_ms) = (out[at].count, out[at].last_ms);
        let first = &mut out[first];
        first.sum.add(&sum);
        first.count += count;
        first.last_ms = first.last_ms.max(last_ms);
        first.title = counted(first.count, "other chat");
        for model in models {
            if !first.models.contains(&model) {
                first.models.push(model);
            }
        }
    }
    out
}

/// `chats` under their leads, a worker's worker under the first of them.
fn led(report: &UsageReport, chats: Vec<Chat>) -> Vec<Led> {
    let root = |at: usize| {
        let mut root = at;
        // As many steps as there are chats end even a loop.
        for _ in 0..report.chats.len() {
            match report.chats[root].lead {
                Some(lead) if (lead as usize) < report.chats.len() && lead as usize != at => {
                    root = lead as usize
                }
                _ => break,
            }
        }
        root
    };
    let roots: Vec<usize> = (0..chats.len()).map(root).collect();
    let mut out: Vec<Option<Led>> = (chats.iter().enumerate())
        .map(|(at, chat)| {
            (roots[at] == at).then(|| Led {
                chat: chat.clone(),
                sum: chat.sum,
                last_ms: chat.last_ms,
                workers: Vec::new(),
            })
        })
        .collect();
    for (at, mut chat) in chats.into_iter().enumerate() {
        if roots[at] != at && chat.opens == Opens::Together {
            chat.title = counted(chat.count, "other worker");
        }
        if roots[at] != at
            && let Some(lead) = &mut out[roots[at]]
        {
            lead.sum.add(&chat.sum);
            lead.last_ms = lead.last_ms.max(chat.last_ms);
            lead.workers.push(chat);
        }
    }
    out.into_iter().flatten().collect()
}

/// For each of the report's chats, what tells its project apart from the
/// others, and the project's name. Those of one name show as many of the
/// folders they are in as it takes to tell them apart.
fn places(report: &UsageReport, model: &SidebarModel) -> Vec<(String, String)> {
    let mut found: Vec<Place> = (report.chats.iter()).map(|c| project(model, c)).collect();
    let mut named: HashMap<&str, HashMap<&str, &str>> = HashMap::new();
    for place in &found {
        (named.entry(&place.name).or_default()).insert(&place.id, &place.path);
    }
    let mut labels: HashMap<String, String> = HashMap::new();
    for twins in named.into_values().filter(|twins| twins.len() > 1) {
        let deepest = twins.values().map(|p| p.split('/').count()).max();
        for folders in 1..deepest.unwrap_or(1) {
            let of: HashMap<&str, String> = (twins.iter())
                .map(|(id, path)| (*id, tail(path, folders + 1)))
                .collect();
            let apart = of.values().collect::<HashSet<_>>().len() == of.len();
            if apart || folders + 1 == deepest.unwrap_or(1) {
                labels.extend(of.into_iter().map(|(id, label)| (id.to_owned(), label)));
                break;
            }
        }
    }
    for place in &mut found {
        if let Some(label) = labels.get(&place.id).filter(|l| !l.is_empty()) {
            // One the user renamed keeps that name.
            place.name = match tail(&place.path, 1) == place.name {
                true => label.clone(),
                false => format!("{} ({label})", place.name),
            };
        }
    }
    found.into_iter().map(|p| (p.id, p.name)).collect()
}

/// The last `parts` parts of `path`.
fn tail(path: &str, parts: usize) -> String {
    let all: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    all[all.len().saturating_sub(parts)..].join("/")
}

struct Place {
    /// What tells it apart: a listed project's ID, else its folder.
    id: String,
    name: String,
    /// Its folder.
    path: String,
}

/// The project `chat` ran in. A removed worktree's is known by the directory
/// chasm keeps a project's worktrees in, and that of a deleted project's
/// folder by where it was; any other directory is its own.
fn project(model: &SidebarModel, chat: &UsageChat) -> Place {
    let of = |p: &ProjectGroup| Place {
        id: p.id.0.clone(),
        name: p.name.clone(),
        path: p.root.clone(),
    };
    let listed = |id: &ProjectId| model.projects.iter().find(|p| p.id == *id).map(of);
    let row = chat.session.and_then(|id| model.agent(id));
    if let Some(found) = row.and_then(|r| r.project.as_ref()).and_then(listed) {
        return found;
    }
    let cwd = chat.cwd.trim_end_matches('/');
    if let Some(found) =
        search::worktree_holding(model, cwd).and_then(|(worktree, ..)| listed(&worktree.project))
    {
        return found;
    }
    let mut parts: Vec<&str> = cwd.split('/').filter(|p| !p.is_empty()).collect();
    let within = (parts.iter().enumerate())
        .filter_map(|(at, part)| Some((at, part.strip_suffix("__worktrees")?)))
        .find(|(_, name)| !name.is_empty());
    if let Some((at, name)) = within {
        let worktrees = format!("/{}/", parts[..=at].join("/"));
        parts.truncate(at);
        parts.push(name);
        let root = format!("/{}", parts.join("/"));
        let its = |p: &&ProjectGroup| {
            let current = p.worktrees.iter().map(|w| &w.path);
            let mut held = current.chain(p.former.iter().map(|f| &f.path));
            p.root == root || held.any(|path| path.starts_with(&worktrees))
        };
        if let Some(found) = model.projects.iter().find(its) {
            return of(found);
        }
    }
    let path = format!("/{}", parts.join("/"));
    // One whose folder is gone has no worktree there that could hold it.
    // A folder project holds its folder only, not those below it.
    let holds = |p: &&ProjectGroup| {
        let root = p.root.trim_end_matches('/');
        let rest = path.strip_prefix(root).filter(|_| !root.is_empty());
        let below = p.kind == chasm_protocol::ProjectKind::Git && p.worktrees.is_empty();
        rest.is_some_and(|r| r.is_empty() || below && r.starts_with('/'))
    };
    if let Some(found) = (model.projects.iter().filter(holds)).max_by_key(|p| p.root.len()) {
        return of(found);
    }
    match parts.last() {
        Some(name) => Place {
            id: path.clone(),
            name: (*name).to_owned(),
            path,
        },
        None => Place {
            id: String::new(),
            name: "Not known".to_owned(),
            path: String::new(),
        },
    }
}

pub fn counted(n: usize, one: &str) -> String {
    match n {
        1 => format!("1 {one}"),
        n => format!("{n} {one}s"),
    }
}

pub fn model_name(id: &str) -> String {
    match id {
        "" => "Not named".to_owned(),
        id => chasm_model::model_short_name(id),
    }
}

/// The step between the chart's lines, and how many lines there are above
/// zero, for bars of at most `max` tokens.
pub fn scale(max: u64) -> (u64, u64) {
    let max = max.max(4);
    let mut power = 1;
    loop {
        // 2.5, once it is a whole number.
        for step in [power, 2 * power, 5 * power / 2, 5 * power] {
            if step * 4 >= max {
                return (step, max.div_ceil(step));
            }
        }
        power *= 10;
    }
}
