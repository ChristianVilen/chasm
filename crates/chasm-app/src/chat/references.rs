//! What a `#` completes, without GPUI: the chats and worktrees a prompt can
//! refer to. [`Known::of`] reads them from the `Index` as the `#` is typed
//! and [`Known::matching`] filters them as typing goes on, so a list on
//! screen keeps its order while agents work. Choosing one writes the
//! mention that a ⌘-click on its sidebar row does.

use std::cmp::Reverse;
use std::collections::HashMap;

use chasm_core::fuzzy::{Fit, find};
use chasm_model::{SessionId, WorktreeMention};
use chasm_protocol::{Disposition, Key, ProjectId, ProjectKind, ProjectRow, Row, WorktreeRow};
use chrono::{Local, TimeZone};

use super::completion::{Choice, Entry, Heading};
use crate::paths::basename;
use crate::sidebar::ago;

/// The most rows of one group.
const SHOWN: usize = 20;

/// The groups, in the order they show before anything is typed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    Chats,
    Worktrees,
}

impl Group {
    const ALL: [Self; 2] = [Self::Chats, Self::Worktrees];

    fn name(self) -> &'static str {
        match self {
            Self::Chats => "Chats",
            Self::Worktrees => "Worktrees",
        }
    }
}

/// Something a prompt can refer to, as its row shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reference {
    pub group: Group,
    /// What it puts in the prompt.
    pub mention: String,
    pub name: String,
    /// The name of its project, or of its folder outside every project.
    pub project: String,
    /// A chat's worktree, by its branch.
    pub worktree: Option<String>,
    pub archived: bool,
    /// What the menu's footer says of it: a chat's agent, or a worktree's
    /// path.
    pub about: String,
    /// It is of the project of the chat being written in.
    here: bool,
    /// When it was last active, in Unix milliseconds.
    at_ms: i64,
}

impl Reference {
    /// Where it is: the project, unless `scoped` to it, and the worktree.
    fn place(&self, scoped: bool) -> String {
        let project = (!scoped).then_some(self.project.as_str());
        let parts: Vec<_> = project
            .into_iter()
            .chain(self.worktree.as_deref())
            .collect();
        parts.join(" · ")
    }
}

/// A reference in the menu, with what its row says beside its name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub reference: Reference,
    pub place: String,
    pub age: String,
}

/// Every chat and worktree that can be referred to, the latest first.
pub struct Known {
    all: Vec<Reference>,
    /// The project of the chat being written in.
    project: Option<String>,
}

impl Known {
    /// Those `rows`, the `Index`, list, but for `writing`, the chat being
    /// written in, tabs never sent anything, and what is another
    /// profile's, which the sidebar doesn't list either.
    pub fn of(rows: &HashMap<Key, Row>, writing: SessionId) -> Self {
        let own = match rows.get(&Key::Session { id: writing }) {
            Some(Row::Session(s)) => Some(s),
            _ => None,
        };
        let profile = own.map_or("", |s| s.profile.as_str());
        let current = own.and_then(|s| s.project.as_ref());
        let mut projects: HashMap<&ProjectId, &ProjectRow> = HashMap::new();
        let mut worktrees: HashMap<(&ProjectId, &str), &WorktreeRow> = HashMap::new();
        for row in rows.values() {
            match row {
                Row::Project(p) => drop(projects.insert(&p.id, p)),
                Row::Worktree(w) => drop(worktrees.insert((&w.project, &w.path), w)),
                _ => {}
            }
        }
        let label = |w: &WorktreeRow| match (&w.branch, projects.get(&w.project)) {
            (_, Some(p)) if p.kind != ProjectKind::Git => crate::paths::tilde(&w.path),
            (Some(branch), _) => branch.clone(),
            (None, _) => basename(&w.path).to_owned(),
        };
        let mut active: HashMap<(&ProjectId, &str), i64> = HashMap::new();
        let mut all = Vec::new();
        for row in rows.values() {
            let Row::Session(s) = row else { continue };
            let at = (s.worktree.as_ref()).map(|w| (&w.project, w.path.as_str()));
            if let Some(at) = at {
                let latest = active.entry(at).or_insert(i64::MIN);
                *latest = (*latest).max(s.last_activity_ms);
            }
            let theirs = !profile.is_empty() && !s.profile.is_empty() && s.profile != profile;
            if s.id == writing || theirs || (s.unprompted && s.title.is_none()) {
                continue;
            }
            let project = s.project.as_ref().and_then(|id| projects.get(id));
            all.push(Reference {
                group: Group::Chats,
                mention: chasm_model::session_mention(s.id),
                name: (s.title.clone())
                    .unwrap_or_else(|| crate::harness::short_name(s.harness).to_owned()),
                project: project.map_or_else(
                    || basename(&s.cwd).to_owned(),
                    |p| p.display_name().to_owned(),
                ),
                worktree: (project.filter(|p| p.kind == ProjectKind::Git))
                    .and(s.worktree.as_ref())
                    .map(|at| match worktrees.get(&(&at.project, at.path.as_str())) {
                        Some(w) => label(w),
                        None => basename(&at.path).to_owned(),
                    }),
                archived: matches!(s.disposition, Some(Disposition::Archived { .. })),
                about: s.harness.display_name().to_owned(),
                here: s.project.as_ref() == current,
                at_ms: s.last_activity_ms,
            });
        }
        for (at, w) in &worktrees {
            let Some(p) = projects.get(&w.project) else {
                continue;
            };
            let theirs = |owner: &String| !profile.is_empty() && owner != profile;
            if p.profile.as_ref().is_some_and(theirs) {
                continue;
            }
            let mention = WorktreeMention {
                project: p.display_name().to_owned(),
                branch: w.branch.clone(),
                path: w.path.clone(),
            };
            all.push(Reference {
                group: Group::Worktrees,
                mention: mention.text(),
                name: label(w),
                project: mention.project,
                worktree: None,
                archived: false,
                about: crate::paths::tilde(&w.path),
                here: Some(&w.project) == current,
                at_ms: [active.get(at).copied(), w.created_ms, w.committed_ms]
                    .into_iter()
                    .flatten()
                    .max()
                    .unwrap_or(0),
            });
        }
        all.sort_by(|a, b| (b.at_ms, &a.name, &a.mention).cmp(&(a.at_ms, &b.name, &b.mention)));
        Self {
            all,
            project: current
                .and_then(|id| projects.get(id))
                .map(|p| p.display_name().to_owned()),
        }
    }

    /// The rows for `query`, under a heading for each group. An empty one
    /// lists the current project's, without what is archived. Any other is
    /// looked for in the names of all of them, scattered letters aside:
    /// the group with the best match comes first, and in it the current
    /// project's before others, and archived ones last, of equals.
    pub fn matching(&self, query: &str, now_ms: i64) -> Vec<Entry> {
        let scoped = query.is_empty();
        // Marks alone, as in `##` or `#!`, name nothing.
        if !scoped && !query.contains(char::is_alphanumeric) {
            return Vec::new();
        }
        type Rank = (Fit, bool, bool);
        let mut hits: Vec<(Rank, &Reference, Vec<usize>)> = (self.all.iter())
            .filter_map(|r| {
                if scoped {
                    let rank = (Fit::Whole, true, true);
                    return (r.here && !r.archived).then_some((rank, r, Vec::new()));
                }
                let found = find(query, &r.name).filter(|f| f.fit > Fit::Scattered)?;
                Some(((found.fit, r.here, !r.archived), r, found.at))
            })
            .collect();
        // Stable, so the latest stay first of equals.
        hits.sort_by_key(|(rank, ..)| Reverse(*rank));
        let mut groups = Group::ALL.to_vec();
        groups.sort_by_key(|g| {
            let best = hits.iter().find(|(_, r, _)| r.group == *g);
            Reverse(best.map(|(rank, ..)| rank.0))
        });
        let mut entries = Vec::new();
        for group in groups {
            let mut heading = Some(Heading {
                text: match (&self.project, scoped) {
                    (Some(project), true) => format!("{} in {project}", group.name()),
                    _ => group.name().to_owned(),
                },
                code: false,
            });
            let of_group = hits.iter().filter(|(_, r, _)| r.group == group);
            let shown: Vec<_> = of_group.take(SHOWN).collect();
            let rows = shown.iter().map(|(_, r, _)| *r).collect::<Vec<_>>();
            for ((_, _, at), listed) in shown.iter().zip(listed(&rows, scoped, now_ms)) {
                entries.push(Entry {
                    choice: Choice::Reference(Box::new(listed)),
                    heading: heading.take(),
                    hits: at.clone(),
                });
            }
        }
        entries
    }
}

/// `rows` with where and how old they are. Those that would read alike say
/// when they were last active, as exactly as tells them apart.
fn listed(rows: &[&Reference], scoped: bool, now_ms: i64) -> Vec<Listed> {
    let mut out: Vec<Listed> = (rows.iter())
        .map(|r| Listed {
            reference: (*r).clone(),
            place: r.place(scoped),
            age: match r.at_ms {
                0 => String::new(),
                ms => ago(ms, now_ms),
            },
        })
        .collect();
    let today = Local
        .timestamp_millis_opt(now_ms)
        .single()
        .map(|now| now.date_naive());
    for time in ["%H:%M", "%H:%M:%S"] {
        let mut alike: HashMap<(String, String, String, bool), usize> = HashMap::new();
        let key = |l: &Listed| {
            (
                l.reference.name.clone(),
                l.place.clone(),
                l.age.clone(),
                l.reference.archived,
            )
        };
        for l in &out {
            *alike.entry(key(l)).or_default() += 1;
        }
        for l in &mut out {
            if alike[&key(l)] > 1
                && let Some(at) = Local.timestamp_millis_opt(l.reference.at_ms).single()
            {
                l.age = match today == Some(at.date_naive()) {
                    true => at.format(time).to_string(),
                    false => at.format(&format!("%b %-d {time}")).to_string(),
                };
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidebar::model::tests::{id, of, project, session, worktree};
    use chasm_protocol::{SessionStatus, SessionSummary, WorktreeRef};

    const HOUR: i64 = 3_600_000;
    const NOW: i64 = 1_000 * HOUR;

    fn chat(n: u8, project: &str, title: &str, edit: impl FnOnce(&mut SessionSummary)) -> Row {
        let path = format!("/code/{project}");
        let Row::Session(mut s) = session(n, &path, Some(project), SessionStatus::Idle {}) else {
            unreachable!()
        };
        s.title = Some(title.into());
        s.worktree = Some(WorktreeRef {
            project: ProjectId(project.into()),
            path,
        });
        s.last_activity_ms = NOW - i64::from(n) * HOUR;
        edit(&mut s);
        Row::Session(s)
    }

    fn archive(s: &mut SessionSummary) {
        s.disposition = Some(Disposition::Archived { since_ms: NOW });
    }

    /// Written in chat 1 of acme.
    fn known(more: Vec<Row>) -> Known {
        let mut rows = vec![
            project("acme", "acme", "/code/acme"),
            worktree("acme", "/code/acme", Some("main"), true),
            worktree("acme", "/code/acme__login", Some("login"), false),
            project("beacon", "beacon", "/code/beacon"),
            worktree("beacon", "/code/beacon", Some("main"), true),
            chat(1, "acme", "Fix the login page", |_| {}),
        ];
        rows.extend(more);
        let rows = rows.into_iter().map(|r| (r.key(), r)).collect();
        Known::of(&rows, id(1))
    }

    /// Headings as `# …`, and rows as `name | place | age`.
    fn shown(known: &Known, query: &str) -> Vec<String> {
        let mut out = Vec::new();
        for e in known.matching(query, NOW) {
            out.extend(e.heading.map(|h| format!("# {}", h.text)));
            let Choice::Reference(l) = e.choice else {
                unreachable!()
            };
            let archived = if l.reference.archived {
                "archived "
            } else {
                ""
            };
            out.push(format!(
                "{} | {} | {archived}{}",
                l.reference.name, l.place, l.age
            ));
        }
        out
    }

    #[test]
    fn nothing_typed_lists_the_current_project_latest_first() {
        let known = known(vec![
            chat(3, "acme", "Older", |_| {}),
            chat(2, "acme", "Newer", |_| {}),
            chat(4, "acme", "Put away", archive),
            chat(5, "beacon", "Elsewhere", |_| {}),
            chat(6, "acme", "", |s| (s.title, s.unprompted) = (None, true)),
        ]);
        assert_eq!(
            shown(&known, ""),
            [
                "# Chats in acme",
                "Newer | main | 2h",
                "Older | main | 3h",
                "# Worktrees in acme",
                "main |  | 1h",
                "login |  | ",
            ]
        );
    }

    #[test]
    fn typing_finds_every_project_s_and_archived_ones_by_name() {
        let known = known(vec![
            chat(2, "beacon", "Login form", |_| {}),
            chat(3, "acme", "Login limits", archive),
            chat(4, "acme", "Login tests", |_| {}),
            chat(5, "acme", "Long evenings", |_| {}),
        ]);
        assert_eq!(
            shown(&known, "login"),
            [
                // Its name is all of what is typed.
                "# Worktrees",
                "login | acme | ",
                "# Chats",
                "Login tests | acme · main | 4h",
                "Login limits | acme · main | archived 3h",
                "Login form | beacon · main | 2h",
            ]
        );
        // The words of a title are found without their spaces; the chat
        // being written in never is.
        assert_eq!(
            shown(&known, "logintests"),
            ["# Chats", "Login tests | acme · main | 4h"]
        );
        assert_eq!(shown(&known, "fixthelogin"), [""; 0]);
    }

    #[test]
    fn what_names_nothing_matches_nothing() {
        let known = known(vec![chat(2, "acme", "Finish off all of #123 ##", |_| {})]);
        for query in ["fff", "#", "!", "!/bin/sh", "-", "1.5", "124"] {
            assert_eq!(shown(&known, query), [""; 0], "{query}");
        }
        assert_eq!(shown(&known, "123").len(), 2);
    }

    #[test]
    fn chats_that_would_read_alike_say_when_they_were_active() {
        let at = |ms: i64| move |s: &mut SessionSummary| s.last_activity_ms = ms;
        let known = known(vec![
            chat(2, "acme", "Review", at(NOW - 5 * HOUR)),
            chat(3, "acme", "Review", at(NOW - 5 * HOUR - 60_000)),
            chat(4, "acme", "Review", at(NOW - 5 * HOUR - 61_000)),
            chat(5, "acme", "Review", at(NOW - 7 * HOUR)),
            chat(6, "beacon", "Review", at(NOW - 5 * HOUR)),
        ]);
        let rows = shown(&known, "review");
        let distinct: std::collections::HashSet<_> = rows.iter().collect();
        assert_eq!((rows.len(), distinct.len()), (6, 6), "{rows:?}");
        assert!(rows.contains(&"Review | acme · main | 7h".to_owned()));
        assert!(rows.contains(&"Review | beacon · main | 5h".to_owned()));
    }

    #[test]
    fn another_profile_s_are_left_out() {
        let rows = [
            of("work", project("acme", "acme", "/code/acme")),
            worktree("acme", "/code/acme", Some("main"), true),
            of("home", project("beacon", "beacon", "/code/beacon")),
            worktree("beacon", "/code/beacon", Some("main"), true),
            of("work", chat(1, "acme", "Here", |_| {})),
            of("work", chat(2, "acme", "Mail", |_| {})),
            of("home", chat(3, "beacon", "Mail", |_| {})),
        ];
        let rows = rows.into_iter().map(|r| (r.key(), r)).collect();
        let known = Known::of(&rows, id(1));
        assert_eq!(
            shown(&known, "mail"),
            ["# Chats", "Mail | acme · main | 2h"]
        );
        assert_eq!(shown(&known, "main").len(), 2);
    }

    #[test]
    fn choosing_writes_what_a_click_on_the_sidebar_does() {
        let known = known(vec![chat(2, "acme", "Newer", |_| {})]);
        let mentions: Vec<String> = (known.matching("", NOW).into_iter())
            .map(|e| e.choice.insert("", chasm_model::Harness::Claude))
            .collect();
        assert_eq!(mentions[0], format!("@session:{}", id(2)));
        assert_eq!(
            mentions[1],
            r#"@worktree:{"project":"acme","branch":"main","path":"/code/acme"}"#
        );
    }

    /// Prints how long a keystroke takes with many chats; run with
    /// `--run-ignored ignored-only --no-capture`.
    #[test]
    #[ignore = "a measurement"]
    fn measure_many_chats() {
        let words = [
            "fix", "login", "review", "sidebar", "merge", "flaky", "docs", "retry",
        ];
        for count in [1_000usize, 5_000, 20_000] {
            let mut rows: HashMap<Key, Row> = HashMap::new();
            for row in [
                project("acme", "acme", "/code/acme"),
                worktree("acme", "/code/acme", Some("main"), true),
                chat(1, "acme", "Here", |_| {}),
            ] {
                rows.insert(row.key(), row);
            }
            for n in 0..count {
                let title: Vec<_> = (0..6).map(|k| words[(n / (k + 1) + k) % 8]).collect();
                let row = chat(2, "acme", &format!("{} {n}", title.join(" ")), |s| {
                    s.id = format!("01JEB6Q8Z3M4N5P6Q7R{n:07}").parse().unwrap();
                    s.last_activity_ms = n as i64;
                    if n % 10 != 0 {
                        archive(s);
                    }
                });
                rows.insert(row.key(), row);
            }
            let started = std::time::Instant::now();
            let known = Known::of(&rows, id(1));
            println!("{count} chats: `#` reads them in {:?}", started.elapsed());
            for query in ["", "l", "lo", "log", "login", "loginreview", "zq"] {
                let started = std::time::Instant::now();
                let n = known.matching(query, NOW).len();
                println!("  {query:?}: {:?}, {n} rows", started.elapsed());
            }
        }
    }
}
