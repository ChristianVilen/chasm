//! The menu that restores an archived session. Sessions are only ever added
//! to the archive, so the menu builds the rows it shows and no others: the
//! latest archived, or the best matches of what is typed among all of them.
//! History lists the rest.

use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use chasm_core::fuzzy::{Fit, STEP, find};
use chasm_protocol::{ProjectId, SessionId};
use chasm_ui::menu::MenuItem;
use chrono::{Local, TimeZone};

use crate::hosts::{HostId, Hosted};

use super::menu::{MenuCtx, Pick, disabled, item, stop_tag};
use super::model::{AgentRow, Archived, ProjectGroup};
use crate::actions::focus::FocusOp;

/// The most sessions the menu shows.
pub const SHOWN: usize = 20;

/// The projects' names, by project.
pub struct Names<'a>(HashMap<&'a ProjectId, &'a str>);

impl<'a> Names<'a> {
    pub fn of(projects: &'a [ProjectGroup]) -> Self {
        Self(projects.iter().map(|p| (&p.id, p.name.as_str())).collect())
    }

    /// The name of `row`'s project; its directory's when the project isn't
    /// listed any more.
    fn get(&self, row: &'a AgentRow) -> &'a str {
        (row.project.as_ref())
            .and_then(|id| self.0.get(id).copied())
            .unwrap_or_else(|| crate::paths::basename(&row.cwd))
    }
}

/// A machine's archived sessions.
pub struct Archive<'a> {
    /// The machine, unless it is the one in view.
    pub elsewhere: Option<&'a HostId>,
    /// The machine's name, if there are several.
    pub machine: Option<&'a str>,
    pub rows: &'a Archived,
    pub names: Names<'a>,
}

/// An archived session with its project's name, its machine if that isn't
/// the one in view, and the machine's name if there are several.
#[derive(Clone, Copy)]
pub struct Entry<'a> {
    row: &'a AgentRow,
    project: &'a str,
    elsewhere: Option<&'a HostId>,
    machine: Option<&'a str>,
}

impl Entry<'_> {
    /// Where it was: its project, on its machine.
    fn place(&self) -> String {
        match self.machine {
            Some(machine) => format!("{} on {machine}", self.project),
            None => self.project.to_owned(),
        }
    }
}

/// The rows found in these archives, each by the archive's index.
type Found = (Vec<Archived>, Vec<(usize, SessionId)>);

/// What is typed in the menu, and what it found last: the window draws far
/// more often than either changes.
#[derive(Default)]
pub struct Search {
    query: String,
    found: RefCell<Option<Found>>,
}

impl Search {
    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn ask(&mut self, query: String) {
        self.query = query;
        self.found.take();
    }

    /// The rows the menu shows of `archives`.
    pub fn rows<'a>(&self, archives: &[Archive<'a>]) -> Vec<Entry<'a>> {
        let mut found = self.found.borrow_mut();
        let known = (found.as_ref()).is_some_and(|(of, _)| {
            of.len() == archives.len() && of.iter().zip(archives).all(|(of, a)| of.same(a.rows))
        });
        if !known {
            let rows = match self.query.trim() {
                "" => recent(archives),
                query => best(archives, query),
            };
            let of = archives.iter().map(|a| a.rows.clone()).collect();
            *found = Some((of, rows));
        }
        (found.iter().flat_map(|(_, rows)| rows))
            .filter_map(|(at, id)| {
                let archive = &archives[*at];
                let row = archive.rows.get(*id)?;
                Some(Entry {
                    row,
                    project: archive.names.get(row),
                    elsewhere: archive.elsewhere,
                    machine: archive.machine,
                })
            })
            .collect()
    }
}

/// The latest archived of all.
fn recent(archives: &[Archive]) -> Vec<(usize, SessionId)> {
    let mut rows: Vec<(usize, &AgentRow)> = (archives.iter().enumerate())
        .flat_map(|(at, a)| a.rows.recent(SHOWN).into_iter().map(move |row| (at, row)))
        .collect();
    rows.sort_by_key(|(_, row)| row.archive_order());
    rows.truncate(SHOWN);
    rows.into_iter().map(|(at, row)| (at, row.id)).collect()
}

/// How well a row matches, the greatest best: in more than scattered
/// letters, with how many words in its title rather than its project's
/// name, how its weakest word falls, then by score.
type Rank = (bool, usize, Fit, i32);

/// The rank of a title and its project for `words`, each of which has to be
/// in one of them.
fn rank(words: &[&str], title: &str, project: &str) -> Option<Rank> {
    let mut rank: Rank = (true, 0, Fit::Whole, 0);
    for word in words {
        let (whole, in_title, fit, score) = [(true, title), (false, project)]
            .into_iter()
            .filter_map(|(in_title, text)| {
                let f = find(word, text)?;
                Some((f.fit > Fit::Scattered, in_title, f.fit, f.score))
            })
            .max()?;
        rank.0 &= whole;
        rank.1 += usize::from(in_title);
        rank.2 = rank.2.min(fit);
        rank.3 += score;
    }
    // Scores less than a step apart are as good.
    rank.3 = rank.3.div_euclid(STEP);
    Some(rank)
}

/// The archived sessions `query` matches best, the latest archived first
/// of equals. Matches of scattered letters show only when nothing matches
/// better.
fn best(archives: &[Archive], query: &str) -> Vec<(usize, SessionId)> {
    let words: Vec<&str> = query.split_whitespace().collect();
    let mut ranked: Vec<(Rank, usize, &AgentRow)> = (archives.iter().enumerate())
        .flat_map(|(at, a)| a.rows.iter().map(move |row| (at, a, row)))
        .filter_map(|(at, a, row)| Some((rank(&words, &row.title, a.names.get(row))?, at, row)))
        .collect();
    if ranked.iter().any(|((whole, ..), ..)| *whole) {
        ranked.retain(|((whole, ..), ..)| *whole);
    }
    ranked.sort_unstable_by_key(|(rank, at, row)| (Reverse(*rank), row.archive_order(), *at));
    ranked.truncate(SHOWN);
    ranked
        .into_iter()
        .map(|(_, at, row)| (at, row.id))
        .collect()
}

/// What tells each of `rows` from the others with its title and project:
/// the directory and harness where they differ, and when each was started
/// where those don't tell them all apart. Never its ID.
fn notes(rows: &[Entry]) -> Vec<Option<String>> {
    let mut groups: HashMap<(&str, String), Vec<usize>> = HashMap::new();
    for (ix, entry) in rows.iter().enumerate() {
        let twins = groups.entry((&entry.row.title, entry.place()));
        twins.or_default().push(ix);
    }
    let mut notes = vec![None; rows.len()];
    for twins in groups.into_values().filter(|twins| twins.len() > 1) {
        let of = |part: &dyn Fn(&AgentRow) -> String| -> Vec<String> {
            twins.iter().map(|&ix| part(rows[ix].row)).collect()
        };
        let distinct = |parts: &[String]| parts.iter().collect::<HashSet<_>>().len();
        let mut parts = vec![
            of(&|r| crate::harness::short_name(r.harness).to_owned()),
            of(&|r| crate::paths::basename(&r.cwd).to_owned()),
        ];
        parts.retain(|part| distinct(part) > 1);
        let join = |parts: &[Vec<String>]| -> Vec<String> {
            (0..twins.len())
                .map(|k| {
                    let of_one: Vec<_> = parts.iter().map(|part| part[k].as_str()).collect();
                    of_one.join(" · ")
                })
                .collect()
        };
        for format in ["%b %-d %H:%M", "%b %-d %H:%M:%S"] {
            if distinct(&join(&parts)) == twins.len() {
                break;
            }
            // Before the rest, which a long directory may cut short.
            let started = of(&|r| {
                let at = Local.timestamp_millis_opt(r.created_ms).single();
                at.map_or_else(String::new, |at| format!("started {}", at.format(format)))
            });
            if parts.first().is_some_and(|p| p[0].starts_with("started ")) {
                parts.remove(0);
            }
            parts.insert(0, started);
        }
        for (&ix, note) in twins.iter().zip(join(&parts)) {
            notes[ix] = Some(note);
        }
    }
    notes
}

/// The menu over `rows`, which what is typed found when `filtered`, and the
/// way to every archived session.
pub fn menu(
    rows: &[Entry],
    filtered: bool,
    cx: impl Fn(Option<&HostId>, SessionId) -> MenuCtx,
    now_ms: i64,
) -> Vec<MenuItem<Pick>> {
    let mut items = Vec::with_capacity(rows.len() + 3);
    if !filtered {
        items.push(MenuItem::heading("Restore an archived session"));
    }
    items.extend(rows.iter().zip(notes(rows)).map(|(entry, note)| {
        let row = entry.row;
        let host = entry.elsewhere;
        let pick = match host {
            Some(host) => Pick::RestoreOn(Hosted::new(host.clone(), row.id)),
            None => Pick::Act(row.id, FocusOp::Restore),
        };
        let why = cx(host, row.id)
            .unavailable()
            .or_else(|| row.stop.as_ref().map(|s| stop_tag(s).0));
        let item = match why {
            None => {
                let since = row.archived_ms().map(|ms| super::ago(ms, now_ms));
                item(&row.title, since, pick)
            }
            Some(why) => disabled(&row.title, Some(why.into()), pick),
        };
        let item = item.aside(entry.place());
        match note {
            Some(note) => item.subtitle(note),
            None => item,
        }
    }));
    items.push(MenuItem::separator());
    items.push(item("Browse all in History…", None, Pick::BrowseArchived));
    items
}

#[cfg(test)]
mod tests {
    use chasm_model::{Harness, RunSeq};
    use chasm_protocol::{Disposition, Row, RunStop, SessionStatus, StopState};

    use super::*;
    use crate::sidebar::menu::tests::{ctx, shown};
    use crate::sidebar::model::SidebarModel;
    use crate::sidebar::model::tests::{project, session};

    /// `n` archived sessions of projects acme and beacon by turns, the
    /// first archived last, changed by `edit`.
    fn model(n: u8, edit: impl Fn(u8, &mut chasm_protocol::SessionSummary)) -> SidebarModel {
        let mut rows = vec![
            project("acme", "acme", "/code/acme"),
            project("beacon", "beacon", "/code/beacon"),
        ];
        rows.extend((1..=n).map(|k| {
            let name = if k % 2 == 1 { "acme" } else { "beacon" };
            let cwd = format!("/code/{name}");
            let mut row = session(k, &cwd, Some(name), SessionStatus::Idle {});
            let Row::Session(s) = &mut row else {
                unreachable!()
            };
            s.title = Some(format!("task {k:03}"));
            s.disposition = Some(Disposition::Archived {
                since_ms: 1_000_000 - i64::from(k),
            });
            edit(k, s);
            row
        }));
        SidebarModel::build(&rows)
    }

    fn archive<'a>(model: &'a SidebarModel, elsewhere: Option<&'a HostId>) -> Archive<'a> {
        Archive {
            elsewhere,
            machine: None,
            rows: &model.archived,
            names: Names::of(&model.projects),
        }
    }

    #[test]
    fn every_machine_s_sessions_are_listed_and_found_together() {
        let titled =
            |title: &'static str| model(2, move |k, s| s.title = Some(format!("{title} {k}")));
        let (here, there) = (titled("here"), titled("there"));
        let build = HostId::Remote(crate::hosts::ServerId::parse("srv-build").unwrap());
        let archives = [
            Archive {
                machine: Some("This machine"),
                ..archive(&here, None)
            },
            Archive {
                machine: Some("build"),
                ..archive(&there, Some(&build))
            },
        ];
        let mut search = Search::default();
        let shown = |search: &Search| {
            menu(&search.rows(&archives), true, |_, _| ctx(), 0)
                .into_iter()
                .filter_map(|i| Some((i.label.to_string(), i.aside?.to_string(), i.action?)))
                .collect::<Vec<_>>()
        };
        let places = shown(&search).into_iter().map(|(_, place, _)| place);
        assert_eq!(
            places.collect::<Vec<_>>(),
            [
                "acme on This machine",
                "acme on build",
                "beacon on This machine",
                "beacon on build"
            ]
        );
        search.ask("there 2".into());
        let id = there.archived.recent(2)[1].id;
        assert_eq!(
            shown(&search),
            [(
                "there 2".to_owned(),
                "beacon on build".to_owned(),
                Pick::RestoreOn(Hosted::new(build.clone(), id))
            )]
        );
    }

    fn found(model: &SidebarModel, query: &str) -> Vec<String> {
        let mut search = Search::default();
        search.ask(query.to_owned());
        (search.rows(&[archive(model, None)]).iter())
            .map(|e| format!("{} {}", e.row.title, e.place()))
            .collect()
    }

    fn items(model: &SidebarModel, query: &str) -> Vec<MenuItem<Pick>> {
        let mut search = Search::default();
        search.ask(query.to_owned());
        let rows = search.rows(&[archive(model, None)]);
        menu(
            &rows,
            !query.is_empty(),
            |_, _| ctx(),
            1_000_000 + 5 * 60_000,
        )
    }

    #[test]
    fn it_shows_the_latest_archived_and_the_way_to_the_rest() {
        let model = model(90, |_, _| {});
        let rows = items(&model, "");
        let sessions: Vec<_> = rows.iter().filter(|i| i.aside.is_some()).collect();
        assert_eq!(sessions.len(), SHOWN);
        assert_eq!(sessions[0].label, "task 001");
        assert_eq!(sessions[0].aside.as_deref(), Some("acme"));
        assert_eq!(sessions[0].detail.as_deref(), Some("5m"));
        assert_eq!(sessions[19].label, "task 020");
        assert_eq!(rows.last().unwrap().action, Some(Pick::BrowseArchived));
    }

    #[test]
    fn typing_finds_sessions_past_those_shown_and_shows_as_many_at_most() {
        let model = model(90, |k, s| {
            if k == 80 {
                s.title = Some("Fix the login redirect".into());
            }
        });
        assert_eq!(found(&model, "login"), ["Fix the login redirect beacon"]);
        assert_eq!(found(&model, "redirect fix").len(), 1);
        let tasks = found(&model, "task");
        assert_eq!(tasks.len(), SHOWN);
        assert_eq!(tasks[0], "task 001 acme");
    }

    #[test]
    fn a_project_matches_below_a_title() {
        let model = model(60, |k, s| {
            if k == 60 {
                s.title = Some("Rename acme".into());
            }
        });
        let rows = found(&model, "acme");
        assert_eq!(rows.len(), SHOWN);
        assert_eq!(rows[..2], ["Rename acme beacon", "task 001 acme"]);
        assert_eq!(found(&model, "beacon 042"), ["task 042 beacon"]);
    }

    #[test]
    fn scattered_letters_match_only_when_nothing_else_does() {
        let model = model(2, |k, s| {
            s.title = Some(["Troubleshooting", "Fix a test"][usize::from(k) - 1].into());
        });
        assert_eq!(found(&model, "test"), ["Fix a test beacon"]);
        assert_eq!(found(&model, "tblshtg"), ["Troubleshooting acme"]);
    }

    #[test]
    fn a_session_whose_project_is_gone_goes_by_its_directory() {
        let model = model(1, |_, s| {
            s.project = Some(ProjectId("gone".into()));
            s.cwd = "/code/old-site".into();
        });
        assert_eq!(found(&model, "old-site"), ["task 001 old-site"]);
    }

    #[test]
    fn sessions_of_one_title_and_project_are_told_apart() {
        let subtitles = |edit: &dyn Fn(u8, &mut chasm_protocol::SessionSummary)| {
            let model = model(5, |k, s| {
                // 2 and 4 are another project's, 5 another title.
                if k < 5 {
                    s.title = Some("same".into());
                }
                edit(k, s);
            });
            (items(&model, "").into_iter())
                .filter(|i| i.aside.as_deref() == Some("acme"))
                .map(|i| i.subtitle.map(String::from))
                .collect::<Vec<_>>()
        };
        let harness = subtitles(&|k, s| {
            if k == 3 {
                s.harness = Harness::Codex;
            }
        });
        assert_eq!(harness, [Some("Claude".into()), Some("Codex".into()), None]);
        let dir = subtitles(&|k, s| s.cwd = format!("/code/acme-{k}"));
        assert_eq!(dir, [Some("acme-1".into()), Some("acme-3".into()), None]);
        // Alike in both, by when they started, to the second if need be.
        for apart in [60_000, 1_000] {
            let started = subtitles(&|k, s| s.created_ms = i64::from(k) * apart);
            assert!(started[0].as_ref().unwrap().starts_with("started "));
            assert_ne!(started[0], started[1]);
            assert_eq!(started[2], None);
        }
    }

    #[test]
    fn restore_waits_for_the_stop() {
        let model = model(3, |k, s| {
            let state = match k {
                1 => return,
                2 => StopState::Stopping {},
                _ => StopState::Failed {
                    detail: "still running".into(),
                },
            };
            s.stop = Some(RunStop {
                run: RunSeq(1),
                since_ms: 0,
                state,
            });
        });
        let rows = items(&model, "");
        assert_eq!(
            shown(&rows),
            [
                "task 001 (5m)",
                "-task 002 (stopping…)",
                "-task 003 (stop failed)",
                "Browse all in History…"
            ]
        );
        let first = model.archived.recent(1)[0].id;
        assert_eq!(rows[1].action, Some(Pick::Act(first, FocusOp::Restore)));
    }

    #[test]
    fn what_was_found_is_found_again_only_when_the_archive_changes() {
        let (one, two) = (model(1, |_, _| {}), model(2, |_, _| {}));
        let search = Search::default();
        let rows = |m: &SidebarModel| search.rows(&[archive(m, None)]).len();
        assert_eq!((rows(&one), rows(&one), rows(&two)), (1, 1, 2));
    }
}
