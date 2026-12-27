//! What History's filters ask chasmd for, and how its rows group.
//!
//! The index knows only where a session ran, so filters on projects and
//! worktrees become a [`HistoryScope`] of the listed worktrees' roots:
//! those whose sessions are wanted, and the rest, so a worktree nested in
//! a wanted one keeps its own sessions out.

use std::collections::HashMap;

use chasm_protocol::{Harness, HistoryFilter, HistoryHit, HistoryScope, ProjectId, WorktreeRef};
use chrono::{DateTime, Datelike, Local, NaiveDate, TimeZone};

use crate::hosts::{HostId, Hosted};
use crate::search;
use crate::sidebar::SidebarModel;

/// When sessions were last active.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum When {
    #[default]
    Any,
    Today,
    Week,
    Month,
}

impl When {
    pub const ALL: [When; 4] = [When::Any, When::Today, When::Week, When::Month];

    pub fn label(self) -> &'static str {
        match self {
            When::Any => "Any time",
            When::Today => "Today",
            When::Week => "Last 7 days",
            When::Month => "Last 30 days",
        }
    }
}

/// Where sessions ran.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Place {
    #[default]
    Any,
    Project(Hosted<ProjectId>),
    /// In that worktree, listed or gone since; then the sessions elsewhere
    /// that mention its path.
    Worktree(Hosted<WorktreeRef>),
    /// Outside every listed worktree, or nowhere known.
    Other,
}

impl Place {
    /// The machine it is on, if on one.
    pub fn host(&self) -> Option<&HostId> {
        match self {
            Place::Project(p) => Some(&p.host),
            Place::Worktree(w) => Some(&w.host),
            Place::Any | Place::Other => None,
        }
    }
}

/// What the worktree a session ran in has now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Any,
    /// A branch checked out: not detached.
    Branch,
    /// A pull request.
    Pr,
}

impl Kind {
    pub const ALL: [Kind; 3] = [Kind::Any, Kind::Branch, Kind::Pr];

    pub fn label(self) -> &'static str {
        match self {
            Kind::Any => "Any worktree",
            Kind::Branch => "On a branch",
            Kind::Pr => "Has a PR",
        }
    }
}

/// What Chasm has done with sessions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    Any,
    Archived,
}

impl Status {
    pub const ALL: [Status; 2] = [Status::Any, Status::Archived];

    pub fn label(self) -> &'static str {
        match self {
            Status::Any => "Any status",
            Status::Archived => "Archived",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filters {
    /// The machine they ran on; `None` for any.
    pub machine: Option<HostId>,
    pub harness: Option<Harness>,
    /// Sessions other tools started, which chasmd hides, are listed too.
    pub tools: bool,
    pub when: When,
    pub place: Place,
    pub kind: Kind,
    pub status: Status,
}

impl Filters {
    /// How many differ from showing everything.
    pub fn count(&self) -> usize {
        [
            self.machine.is_some(),
            self.harness.is_some(),
            self.tools,
            self.when != When::Any,
            self.place != Place::Any,
            self.kind != Kind::Any,
            self.status != Status::Any,
        ]
        .into_iter()
        .filter(|&on| on)
        .count()
    }

    /// Whether sessions of `host` can match.
    pub fn takes(&self, host: &HostId) -> bool {
        let only = |of: Option<&HostId>| of.is_none_or(|of| of == host);
        only(self.machine.as_ref()) && only(self.place.host())
    }

    /// The machine they name, by itself or by its project.
    pub fn host(&self) -> Option<&HostId> {
        self.machine.as_ref().or(self.place.host())
    }

    /// The filter chasmd applies on a machine it takes, whose index is
    /// `model`, at `now`.
    pub fn request(&self, model: &SidebarModel, now: DateTime<Local>) -> HistoryFilter {
        let day_start = |days_back: i64| {
            let date = now.date_naive() - chrono::Duration::days(days_back);
            local_midnight(date).timestamp_millis()
        };
        let since_ms = match self.when {
            When::Any => None,
            When::Today => Some(day_start(0)),
            When::Week => Some(day_start(6)),
            When::Month => Some(day_start(29)),
        };
        HistoryFilter {
            profile: None,
            harness: self.harness,
            since_ms,
            until_ms: None,
            scope: self.scope(model),
            // Where a session that only mentions it ran, the filter on
            // what that worktree has now can't tell.
            mentions: match &self.place {
                Place::Worktree(w) if self.kind == Kind::Any => Some(w.value.path.clone()),
                _ => None,
            },
            hidden: self.tools,
            archived: self.status == Status::Archived,
        }
    }

    fn scope(&self, model: &SidebarModel) -> Option<HistoryScope> {
        if self.place == Place::Any && self.kind == Kind::Any {
            return None;
        }
        let mut scope = HistoryScope {
            others: self.place == Place::Other && self.kind == Kind::Any,
            ..HistoryScope::default()
        };
        for p in &model.projects {
            for w in &p.worktrees {
                let here = match &self.place {
                    Place::Any => true,
                    Place::Project(of) => of.value == p.id,
                    Place::Worktree(of) => of.value.project == p.id && of.value.path == w.path,
                    Place::Other => false,
                };
                let kind = match self.kind {
                    Kind::Any => true,
                    Kind::Branch => !w.detached,
                    Kind::Pr => w.pr.is_some(),
                };
                match here && kind {
                    true => scope.include.push(w.path.clone()),
                    false => scope.exclude.push(w.path.clone()),
                }
                if w.folder {
                    scope.exact.push(w.path.clone());
                }
            }
        }
        // One removed since still has the sessions that ran there.
        if let Place::Worktree(w) = &self.place
            && self.kind == Kind::Any
            && !scope.include.contains(&w.value.path)
        {
            scope.include.push(w.value.path.clone());
            scope.exclude.retain(|path| *path != w.value.path);
        }
        Some(scope)
    }
}

/// Midnight of `date` here, or the earliest time of it a change of clocks
/// leaves.
fn local_midnight(date: NaiveDate) -> DateTime<Local> {
    let midnight = date.and_hms_opt(0, 0, 0).expect("midnight is a time");
    Local
        .from_local_datetime(&midnight)
        .earliest()
        .unwrap_or_else(|| Local.from_utc_datetime(&midnight))
}

/// How rows group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    /// Not at all: a query's matches, the best first.
    Best,
    Day,
    Project,
}

/// The heading of the day `ms` falls on, seen at `now`: Today, Yesterday,
/// a weekday within the week, else the date.
pub fn day_label(ms: i64, now: DateTime<Local>) -> String {
    let Some(at) = Local.timestamp_millis_opt(ms).single() else {
        return "Unknown date".to_owned();
    };
    let (day, today) = (at.date_naive(), now.date_naive());
    let back = (today - day).num_days();
    match back {
        ..=0 => "Today".to_owned(),
        1 => "Yesterday".to_owned(),
        2..=6 => at.format("%A").to_string(),
        _ if day.year() == today.year() => at.format("%B %-d").to_string(),
        _ => at.format("%B %-d, %Y").to_string(),
    }
}

/// The project `hit` ran in, with its name: the project of the listed
/// worktree holding its directory, else none.
pub fn project_of(model: &SidebarModel, hit: &HistoryHit) -> Option<(ProjectId, String)> {
    let (worktree, name, _) = search::worktree_holding(model, hit.cwd.as_deref()?)?;
    Some((worktree.project, name))
}

/// The name of `worktree`: its label in `model`, else its directory's.
pub fn worktree_name(model: &SidebarModel, worktree: &WorktreeRef) -> String {
    match model.worktree(worktree) {
        Some((_, w)) => w.label.clone(),
        None => {
            let path = worktree.path.trim_end_matches('/');
            path.rsplit('/').next().unwrap_or(path).to_owned()
        }
    }
}

/// Whether `hit` ran in the worktree at `path` or below it, rather than in
/// one nested there or elsewhere.
pub fn ran_in(model: &SidebarModel, path: &str, hit: &HistoryHit) -> bool {
    let Some(cwd) = hit.cwd.as_deref() else {
        return false;
    };
    match search::worktree_holding(model, cwd) {
        Some((w, ..)) if w.path.len() >= path.len() => w.path == path,
        _ => cwd
            .strip_prefix(path)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/')),
    }
}

/// The rows in the order shown, each under its group's heading, `None`
/// for none: by day or best match, as `hits` are, with those that only
/// mention the worktree `place` names after its own under one heading; by
/// project, each project's rows together, in the order projects first
/// appear, sessions elsewhere last. `of` is a machine's index, with what
/// its projects' headings call it, if anything.
pub fn arrange<'a>(
    hits: &[Hosted<HistoryHit>],
    group: Group,
    place: &Place,
    of: impl Fn(&HostId) -> (&'a SidebarModel, Option<&'a str>),
    now: DateTime<Local>,
) -> Vec<(Option<String>, Vec<usize>)> {
    let elsewhere = |hit: &Hosted<HistoryHit>| match place {
        Place::Worktree(w) if !ran_in(of(&hit.host).0, &w.value.path, &hit.value) => {
            let name = worktree_name(of(&w.host).0, &w.value);
            Some(format!("Elsewhere, mentions {name}"))
        }
        _ => None,
    };
    let mut groups: Vec<(Option<String>, Vec<usize>)> = Vec::new();
    // Where each project's group is, by the project: two may share a name.
    let mut projects: HashMap<(&HostId, ProjectId), usize> = HashMap::new();
    let mut other = Vec::new();
    for (at, hit) in hits.iter().enumerate() {
        match group {
            // Days come in order, and what is elsewhere last: only the last
            // group can grow.
            Group::Best | Group::Day => {
                let day = || (group == Group::Day).then(|| day_label(hit.value.last_ms, now));
                let label = elsewhere(hit).or_else(day);
                match groups.last_mut() {
                    Some((last, rows)) if *last == label => rows.push(at),
                    _ => groups.push((label, vec![at])),
                }
            }
            Group::Project => {
                let (model, machine) = of(&hit.host);
                match project_of(model, &hit.value) {
                    Some((id, name)) => {
                        let ix = *projects.entry((&hit.host, id)).or_insert_with(|| {
                            groups.push((Some(on(name, machine)), Vec::new()));
                            groups.len() - 1
                        });
                        groups[ix].1.push(at);
                    }
                    None => other.push(at),
                }
            }
        }
    }
    if !other.is_empty() {
        groups.push((Some("Elsewhere".to_owned()), other));
    }
    groups
}

/// `name`, of something on `machine` if it is named.
pub fn on(name: String, machine: Option<&str>) -> String {
    match machine {
        Some(machine) => format!("{name} on {machine}"),
        None => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use chasm_protocol::{PrState, ProjectRow, PullRequest, Row as IndexRow, WorktreeRow};

    fn model() -> SidebarModel {
        let worktree = |project: &str, path: &str, branch: Option<&str>, main: bool, pr: bool| {
            IndexRow::Worktree(WorktreeRow {
                project: ProjectId(project.into()),
                path: path.into(),
                branch: branch.map(str::to_owned),
                head: None,
                main,
                base: None,
                locked: false,
                prunable: false,
                diff: None,
                uncommitted: None,
                commits: 0,
                committed_ms: None,
                created_ms: None,
                upstream: None,
                pr: pr.then(|| PullRequest {
                    number: 7,
                    url: "https://example.com/pr/7".into(),
                    state: PrState::Open,
                    checks: None,
                    review: None,
                    head_sha: None,
                    base: None,
                    ..Default::default()
                }),
                issue: None,
            })
        };
        let project = |id: &str, root: &str| {
            IndexRow::Project(ProjectRow {
                former: Vec::new(),
                worktrees_unread: false,
                muted: false,
                env_hint_hidden: false,
                images_unread: false,
                profile: None,
                id: ProjectId(id.into()),
                name: id.into(),
                renamed: None,
                root: root.into(),
                common_git_dir: Some(format!("{root}/.git")),
                kind: Default::default(),
                last_harness: None,
                icon: None,
                images: Vec::new(),
                github: None,
            })
        };
        let rows = [
            project("acme", "/code/acme"),
            worktree("acme", "/code/acme", Some("main"), true, false),
            worktree(
                "acme",
                "/code/acme/.worktrees/feat",
                Some("feat"),
                false,
                true,
            ),
            worktree("acme", "/code/acme/.worktrees/det", None, false, false),
            project("beacon", "/code/beacon"),
            worktree("beacon", "/code/beacon", Some("main"), true, false),
        ];
        SidebarModel::build_placed(&rows)
    }

    fn filters(place: Place, kind: Kind) -> Filters {
        Filters {
            place,
            kind,
            ..Filters::default()
        }
    }

    fn scope(f: Filters) -> Option<HistoryScope> {
        f.request(&model(), Local::now()).scope
    }

    #[test]
    fn showing_everything_needs_no_scope() {
        assert_eq!(scope(Filters::default()), None);
        assert_eq!(Filters::default().count(), 0);
    }

    #[test]
    fn a_project_keeps_its_worktrees_and_leaves_out_the_rest() {
        let acme = ProjectId("acme".into());
        let s = scope(filters(Place::Project(here(acme)), Kind::Any)).unwrap();
        assert_eq!(
            s.include,
            [
                "/code/acme",
                "/code/acme/.worktrees/det",
                "/code/acme/.worktrees/feat"
            ]
        );
        assert_eq!(s.exclude, ["/code/beacon"]);
        assert!(!s.others);
    }

    #[test]
    fn a_pr_filter_leaves_out_the_worktrees_nested_without_one() {
        let s = scope(filters(Place::Any, Kind::Pr)).unwrap();
        assert_eq!(s.include, ["/code/acme/.worktrees/feat"]);
        assert_eq!(
            s.exclude,
            ["/code/acme", "/code/acme/.worktrees/det", "/code/beacon"]
        );
        assert!(!s.others);
        let s = scope(filters(Place::Any, Kind::Branch)).unwrap();
        assert_eq!(s.exclude, ["/code/acme/.worktrees/det"]);
    }

    #[test]
    fn elsewhere_is_every_place_no_listed_worktree_holds() {
        let s = scope(filters(Place::Other, Kind::Any)).unwrap();
        assert!(s.include.is_empty());
        assert_eq!(s.exclude.len(), 4);
        assert!(s.others);
        // No worktree there has a PR: nothing.
        let s = scope(filters(Place::Other, Kind::Pr)).unwrap();
        assert!(s.include.is_empty() && !s.others);
    }

    #[test]
    fn a_worktree_s_own_sessions_come_first_then_those_that_mention_it() {
        let feat = |path: &str| {
            Place::Worktree(here(WorktreeRef {
                project: ProjectId("acme".into()),
                path: path.into(),
            }))
        };
        let path = "/code/acme/.worktrees/feat";
        let asked = filters(feat(path), Kind::Any).request(&model(), Local::now());
        let s = asked.scope.unwrap();
        assert_eq!(s.include, [path]);
        assert_eq!(s.exclude.len(), 3);
        assert_eq!(asked.mentions.as_deref(), Some(path));
        // Narrowed to worktrees with a PR, only what ran in one.
        let asked = filters(feat(path), Kind::Pr).request(&model(), Local::now());
        assert_eq!(asked.scope.unwrap().include, [path]);
        assert_eq!(asked.mentions, None);
        // Removed since, it still has the sessions that ran there.
        let gone = "/code/acme/.worktrees/gone";
        let asked = filters(feat(gone), Kind::Any).request(&model(), Local::now());
        assert_eq!(asked.scope.unwrap().include, [gone]);
        assert_eq!(
            worktree_name(
                &model(),
                &WorktreeRef {
                    project: ProjectId("acme".into()),
                    path: gone.into(),
                }
            ),
            "gone"
        );

        let now = Local.with_ymd_and_hms(2026, 3, 10, 9, 0, 0).unwrap();
        let at = |d| {
            let day = Local.with_ymd_and_hms(2026, 3, d, 1, 0, 0);
            day.unwrap().timestamp_millis()
        };
        let model = model();
        let own = |_: &HostId| (&model, None);
        let hits = [
            hit("in", Some(path), at(10)),
            hit("below", Some("/code/acme/.worktrees/feat/src"), at(9)),
            hit("main", Some("/code/acme"), at(10)),
            hit("nowhere", None, at(8)),
        ];
        assert_eq!(
            arrange(&hits, Group::Day, &feat(path), own, now),
            [
                (Some("Today".to_owned()), vec![0]),
                (Some("Yesterday".to_owned()), vec![1]),
                (Some("Elsewhere, mentions feat".to_owned()), vec![2, 3]),
            ]
        );
        assert_eq!(
            arrange(&hits, Group::Best, &feat(path), own, now),
            [
                (None, vec![0, 1]),
                (Some("Elsewhere, mentions feat".to_owned()), vec![2, 3]),
            ]
        );
    }

    #[test]
    fn time_windows_start_at_local_midnight() {
        let now = Local.with_ymd_and_hms(2026, 3, 10, 15, 30, 0).unwrap();
        let since = |when| {
            Filters {
                when,
                ..Filters::default()
            }
            .request(&model(), now)
            .since_ms
        };
        let midnight = |d| local_midnight(NaiveDate::from_ymd_opt(2026, 3, d).unwrap());
        assert_eq!(since(When::Any), None);
        assert_eq!(since(When::Today), Some(midnight(10).timestamp_millis()));
        assert_eq!(since(When::Week), Some(midnight(4).timestamp_millis()));
    }

    fn here<T>(value: T) -> Hosted<T> {
        Hosted::new(HostId::Local, value)
    }

    fn hit(id: &str, cwd: Option<&str>, last_ms: i64) -> Hosted<HistoryHit> {
        here(HistoryHit {
            profile: None,
            counts: None,
            harness: Harness::Claude,
            native_id: id.into(),
            title: id.into(),
            title_matches: Vec::new(),
            missing: Vec::new(),
            cwd: cwd.map(str::to_owned),
            last_ms,
            snippet: None,
            session: None,
            path: String::new(),
            resume_command: format!("claude --resume {id}"),
            no_fork: None,
            archived: None,
        })
    }

    #[test]
    fn rows_group_by_calendar_day_and_by_project() {
        let now = Local.with_ymd_and_hms(2026, 3, 10, 9, 0, 0).unwrap();
        let at = |d, h| {
            Local
                .with_ymd_and_hms(2026, 3, d, h, 0, 0)
                .unwrap()
                .timestamp_millis()
        };
        let hits = [
            hit("a", Some("/code/acme/src"), at(10, 1)),
            hit("b", Some("/code/beacon"), at(9, 23)),
            hit("c", Some("/tmp/x"), at(9, 1)),
            hit("d", Some("/code/acme/.worktrees/feat"), at(5, 1)),
            hit("e", None, at(1, 1)),
        ];
        let model = model();
        assert_eq!(
            arrange(&hits, Group::Day, &Place::Any, |_| (&model, None), now),
            [
                (Some("Today".to_owned()), vec![0]),
                (Some("Yesterday".to_owned()), vec![1, 2]),
                (Some("Thursday".to_owned()), vec![3]),
                (Some("March 1".to_owned()), vec![4]),
            ]
        );
        assert_eq!(
            arrange(&hits, Group::Project, &Place::Any, |_| (&model, None), now),
            [
                (Some("acme".to_owned()), vec![0, 3]),
                (Some("beacon".to_owned()), vec![1]),
                (Some("Elsewhere".to_owned()), vec![2, 4]),
            ]
        );
        // A project of the same ID on a server is another.
        let build = HostId::Remote(crate::hosts::ServerId::parse("srv-build").unwrap());
        let there = |hit: Hosted<HistoryHit>| Hosted::new(build.clone(), hit.value);
        let both = [
            hits[0].clone(),
            there(hits[0].clone()),
            there(hits[2].clone()),
        ];
        let of = |host: &HostId| (&model, (!host.is_local()).then_some("build"));
        assert_eq!(
            arrange(&both, Group::Project, &Place::Any, of, now),
            [
                (Some("acme".to_owned()), vec![0]),
                (Some("acme on build".to_owned()), vec![1]),
                (Some("Elsewhere".to_owned()), vec![2]),
            ]
        );
        let last_year = Local.with_ymd_and_hms(2025, 12, 24, 9, 0, 0).unwrap();
        assert_eq!(
            day_label(last_year.timestamp_millis(), now),
            "December 24, 2025"
        );
    }
}
