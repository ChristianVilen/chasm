//! Looks up what an argument can be given, each value with a short
//! description. What can't be read is left out: Tab has no way to say why.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use chasm_client::ctl::Session;
use chasm_config::AgentPreset;
use chasm_core::channel::ChannelPaths;
use chasm_model::{Harness, ModelOption, SessionId};
use chasm_protocol::layout::{Binding, Node, WorktreeLayout};
use chasm_protocol::{
    FetchBody, FetchReq, HistoryFilter, Job, JobOwner, LiveSnapshot, Row, SessionRole,
    SessionStatus, TerminalKind, TerminalRow, Topic, TopicSnapshot, WatchScope, WorktreeRef,
    WorktreeRow,
};
use chasm_worktree::list::RevisionKind;

use super::left;
use super::line::Line;
use super::table::Values;
use crate::agent::address::{Agent, Agents, handle};
use crate::agent::digest::{State, age, one_line};

/// Each value and its description, empty if it has none.
pub type Found = Vec<(String, String)>;

/// The most past sessions offered.
const PAST: u32 = 100;
/// The longest title in a description, in characters.
const TITLE_MAX: usize = 50;
/// How many of a harness's latest sessions are asked for its models.
const MODEL_SESSIONS: usize = 3;
/// How long a removed worktree's snapshot is kept.
const SNAPSHOT_MS: i64 = 30 * 24 * 3600 * 1000;

/// The values of kind `values` for the word `typed` after `line`, the
/// likeliest first. They needn't start with `typed`.
pub fn find(values: Values, line: &'static Line, typed: &str) -> Found {
    let ask = Ask { line, typed };
    ask.find(values).unwrap_or_default()
}

struct Ask<'a> {
    line: &'static Line,
    typed: &'a str,
}

impl Ask<'_> {
    fn find(&self, values: Values) -> Option<Found> {
        Some(match values {
            Values::Free | Values::File | Values::Dir => Vec::new(),
            Values::ProjectPath => self.project_paths()?,
            Values::WorktreePath => self.worktree_paths()?,
            Values::Agent => self.agents(|a| !a.archived())?,
            Values::AgentTurn => match self.typed.split_once('#') {
                Some((agent, _)) => self.turns(agent)?,
                None => self.agents(|a| !a.archived())?,
            },
            Values::WaitingAgent => self.agents(|a| State::of(a) == State::NeedsYou)?,
            Values::ArchivedAgent => self.agents(Agent::archived)?,
            Values::AgentOrWorktree => {
                let rows = index()?;
                let mut found = self.agents_of(&rows, |a| !a.archived());
                let seen: HashSet<_> = found.iter().map(|(v, _)| v.clone()).collect();
                let more = worktree_names(&rows, |w| !w.main);
                found.extend(more.into_iter().filter(|(v, _)| !seen.contains(v)));
                found
            }
            Values::Past => {
                let mut found = self.agents(|a| {
                    !a.archived() && !matches!(a.summary.status, SessionStatus::New {})
                })?;
                found.extend(self.past().unwrap_or_default());
                found
            }
            Values::Resumable => {
                let mut found = self.agents(Agent::archived)?;
                found.extend(self.past().unwrap_or_default());
                found
            }
            Values::Session => self.sessions("")?,
            Values::SessionOrCurrent => {
                let mut found = vec![("current".into(), "The session this runs in".into())];
                found.extend(self.sessions("").unwrap_or_default());
                found
            }
            Values::Topic => {
                let mut found: Found = vec![
                    ("index".into(), "Sessions, terminals and worktrees".into()),
                    ("workspace".into(), "Window layouts".into()),
                ];
                if self.typed.contains(':') {
                    found.extend(self.sessions("live:")?);
                    found.extend(self.sessions("timeline:")?);
                } else {
                    found.push(("live:".into(), "One session's live state".into()));
                    found.push(("timeline:".into(), "One session's items".into()));
                }
                found
            }
            Values::RequestNumber => numbered(self.agent_live("agent")?.state.open_requests),
            Values::Choice => self.choices()?,
            Values::Heartbeat => {
                let session = self.target()?;
                let FetchBody::Heartbeats { heartbeats } = fetch(FetchReq::Heartbeats { session })?
                else {
                    return None;
                };
                (heartbeats.into_iter())
                    .filter(|b| b.ended.is_none())
                    .map(|b| (b.name.unwrap_or(b.id), one_line(&b.prompt, TITLE_MAX)))
                    .collect()
            }
            Values::Automation => (index()?.into_iter())
                .filter_map(|row| match row {
                    Row::Automation(a) => Some((a.name.clone(), a.repeat.words())),
                    _ => None,
                })
                .collect(),
            Values::ReportKind => (chasm_protocol::ReportKind::ALL.iter())
                .map(|k| (k.as_str().to_owned(), String::new()))
                .collect(),
            Values::AgentMode => (chasm_model::AgentMode::ALL.iter())
                .map(|m| (m.as_str().to_owned(), String::new()))
                .collect(),
            Values::Watch => {
                let scope = WatchScope::Session {
                    session: self.target()?,
                };
                let FetchBody::Watches { watches } = fetch(FetchReq::Watches { scope })? else {
                    return None;
                };
                (watches.into_iter())
                    .map(|w| (w.id.0, one_line(&w.title, TITLE_MAX)))
                    .collect()
            }
            Values::Worktree => worktree_names(&index()?, |_| true),
            Values::LocalWorktree => self.local_worktrees(false)?,
            Values::AnyLocalWorktree => self.local_worktrees(true)?,
            Values::ProjectName => (index()?.into_iter())
                .filter_map(|row| match row {
                    Row::Project(p) => Some((p.name, p.root)),
                    _ => None,
                })
                .collect(),
            Values::ProjectId => (index()?.into_iter())
                .filter_map(|row| match row {
                    Row::Project(p) => Some((p.id.0.clone(), p.display_name().to_owned())),
                    _ => None,
                })
                .collect(),
            Values::Checkout => {
                let (tools, catalog) = self.catalog()?;
                let found = chasm_worktree::list::checkouts(&tools, &catalog.project, false);
                (found.ok()?.branches.into_iter())
                    .map(|b| (b.name, b.author))
                    .collect()
            }
            Values::Branch => self.revisions(|k| k == RevisionKind::Branch)?,
            Values::Tag => self.revisions(|k| k == RevisionKind::Tag)?,
            Values::Revision => self.revisions(|_| true)?,
            Values::Head => {
                let (_, catalog) = self.catalog()?;
                let here = chasm_core::os::canonicalize(".").ok()?;
                let head = catalog.checkout_at(&here)?.head.clone()?;
                vec![(head.to_string(), "The commit checked out here".into())]
            }
            Values::PullRequest => self.pull_requests()?,
            Values::Snapshot => self.snapshots()?,
            Values::CleanupReason => [
                ("merged", "Its pull request is merged"),
                ("base", "Nothing beyond its base"),
                ("closed", "Its pull request is closed"),
                ("gone", "Its remote branch is deleted"),
                ("idle", "Unused for a while"),
            ]
            .map(|(v, h)| (v.to_owned(), h.to_owned()))
            .to_vec(),
            Values::Harness => (Harness::ALL.iter())
                .map(|h| (h.as_str().to_owned(), h.display_name().to_owned()))
                .collect(),
            Values::Preset => (crate::config::agent_presets(&channel()?).ok()?.into_iter())
                .map(|(name, preset)| (name, preset_text(&preset)))
                .collect(),
            Values::Model => self.models()?,
            Values::Effort => self.efforts()?,
            Values::Profile => (crate::config::profiles(&channel()?).ok()?.into_iter())
                .map(|id| (id, String::new()))
                .collect(),
            Values::Terminal => self.terminals()?,
            Values::Pane | Values::Window | Values::Divider => self.layout(values)?,
            Values::DocsPage => self.docs(),
            Values::Release => {
                let (oldest, newest) = (
                    semver::Version::new(0, 0, 0),
                    semver::Version::new(u64::MAX, 0, 0),
                );
                let embedded = chasm_update::changelog::EMBEDDED;
                (chasm_update::changelog::releases_between(embedded, &oldest, &newest).into_iter())
                    .map(|r| (r.version.to_string(), r.date.unwrap_or_default()))
                    .collect()
            }
            // From the folder: asking chasmd would start the programs.
            Values::StatusItem => crate::statusbar::programs()?,
            Values::StatusEntry => (chasm_config::BarPart::ALL.into_iter())
                .map(|part| (part.as_str().to_owned(), "Chasm's own".to_owned()))
                .chain(crate::statusbar::programs()?)
                .collect(),
            Values::StatusPiece => {
                let name = self.line.value("item")?;
                let name = name.strip_prefix("./").unwrap_or(name);
                let TopicSnapshot::StatusBar { rows } = snapshot(Topic::StatusBar {})? else {
                    return None;
                };
                let picture = rows.into_iter().find_map(|row| match row {
                    Row::StatusItem(i) if i.file == name || i.name() == name => i.picture,
                    _ => None,
                })?;
                let ids = crate::statusbar::drawn::ids(&picture).into_iter();
                ids.map(|id| (id.to_owned(), String::new())).collect()
            }
            Values::DevServer => {
                let mut found = Vec::new();
                for job in jobs()? {
                    let program = program(&job);
                    let web = job.ports.iter().filter(|p| p.web != Some(false));
                    found.extend(web.map(|p| (p.port.to_string(), program.clone())));
                }
                found
            }
            Values::Run
            | Values::Turn
            | Values::Request
            | Values::Task
            | Values::Queued
            | Values::QueuedEdit
            | Values::Stashed
            | Values::Intent => self.of_session(values)?,
            Values::WorktreeOp | Values::WorktreeAttempt => (index()?.into_iter())
                .filter_map(|row| match row {
                    Row::WorktreeOp(op) => {
                        let id = match values {
                            Values::WorktreeOp => op.id,
                            _ => op.attempt,
                        };
                        let named = self.line.value("op").is_none_or(|o| o == op.id.to_string());
                        (values == Values::WorktreeOp || named).then(|| (id.to_string(), op.path))
                    }
                    _ => None,
                })
                .collect(),
            Values::JobPid => (jobs()?.iter())
                .map(|j| (j.pid.to_string(), program(j)))
                .collect(),
            Values::JobStart => {
                let pid = self.line.value("pid")?;
                (jobs()?.iter())
                    .filter(|j| j.pid.to_string() == pid)
                    .map(|j| (j.start_us.to_string(), program(j)))
                    .collect()
            }
        })
    }

    /// The agents `wanted` but automations' runs, by address, those that need the user first.
    fn agents(&self, wanted: impl Fn(&Agent) -> bool) -> Option<Found> {
        Some(self.agents_of(&index()?, wanted))
    }

    fn agents_of(&self, rows: &[Row], wanted: impl Fn(&Agent) -> bool) -> Found {
        let agents = Agents::of(rows);
        let given: HashSet<&str> = self.line.all("agents").collect();
        let mut agents: Vec<&Agent> = (agents.agents.iter())
            .filter(|a| a.summary.role != (SessionRole::AutomationRun {}))
            .filter(|a| wanted(a) && !given.contains(a.address.as_str()))
            .collect();
        agents.sort_by_key(|a| {
            let rank = match State::of(a) {
                State::NeedsYou => 0,
                State::Failed => 1,
                State::Working => 2,
                State::Idle => 3,
                State::Archived => 4,
            };
            (rank, -a.summary.last_activity_ms)
        });
        let by = |name: fn(&Agent) -> String| -> Found {
            (agents.iter())
                .map(|a| (name(a), format!("{} ({})", title(a), State::of(a).as_str())))
                .collect()
        };
        let found = by(|a| a.address.clone());
        // Every session goes by its ID too.
        match self.typed.len() >= 4 && !found.iter().any(|(v, _)| v.starts_with(self.typed)) {
            true => by(|a| a.id().to_string()),
            false => found,
        }
    }

    /// Every session but automations' runs, by its whole ID, after `prefix`.
    fn sessions(&self, prefix: &str) -> Option<Found> {
        let mut agents = Agents::of(&index()?).agents;
        agents.retain(|a| a.summary.role != (SessionRole::AutomationRun {}));
        agents.sort_by_key(|a| (a.archived(), -a.summary.last_activity_ms));
        Some(
            (agents.iter())
                .map(|a| {
                    let help = format!("{} ({})", title(a), a.address);
                    (format!("{prefix}{}", a.id()), help)
                })
                .collect(),
        )
    }

    /// Past sessions of every harness, or of the one typed.
    fn past(&self) -> Option<Found> {
        let harness = (self.typed.split_once(':')).and_then(|(h, _)| Harness::parse(h));
        let what = FetchReq::BrowseHistory {
            query: String::new(),
            filter: HistoryFilter {
                harness,
                ..Default::default()
            },
            after: None,
            limit: PAST,
            order: Default::default(),
        };
        let FetchBody::BrowseHistory { hits, .. } = fetch(what)? else {
            return None;
        };
        let now = chasm_core::clock::now_ms();
        let found = hits.into_iter().map(|h| {
            let title = one_line(&h.title, TITLE_MAX);
            let value = format!("{}:{}", h.harness, h.native_id);
            (value, format!("{title} ({} ago)", age(now - h.last_ms)))
        });
        Some(found.collect())
    }

    /// The turns of `agent`, as `<agent>#<n>`, the latest first.
    fn turns(&self, agent: &str) -> Option<Found> {
        let agents = Agents::of(&index()?);
        let session = agents.resolve(agent).ok()?.id();
        let what = FetchReq::SessionPrompts {
            session,
            before: chasm_protocol::TimelinePos(i64::MAX as u64),
        };
        let FetchBody::SessionPrompts { prompts } = fetch(what)? else {
            return None;
        };
        let turns = prompts.into_iter().enumerate().rev();
        Some(
            turns
                .map(|(i, p)| (format!("{agent}#{}", i + 1), one_line(&p.text, TITLE_MAX)))
                .collect(),
        )
    }

    /// The live state of the agent argument `id` names.
    fn agent_live(&self, id: &str) -> Option<LiveSnapshot> {
        let agents = Agents::of(&index()?);
        live(agents.resolve(self.line.value(id)?).ok()?)
    }

    /// The agent `--agent` names, else the one running this.
    fn target(&self) -> Option<SessionId> {
        match self.line.value("agent") {
            Some(agent) => Some(Agents::of(&index()?).resolve(agent).ok()?.id()),
            None => crate::agent::me(),
        }
    }

    /// The options of the question at this place among the answers.
    fn choices(&self) -> Option<Found> {
        let requests = self.agent_live("agent")?.state.open_requests;
        let n = match self.line.value("request") {
            Some(n) => n.parse::<usize>().ok()?.checked_sub(1)?,
            None => 0,
        };
        let chasm_model::Request::Question { questions } = &requests.get(n)?.req else {
            return None;
        };
        let question = questions.get(self.line.all("choices").count())?;
        let options = question.options.iter();
        Some(
            options
                .map(|o| (o.label.clone(), o.description.clone().unwrap_or_default()))
                .collect(),
        )
    }

    /// The project the line is about: the one it names, else the one here.
    fn project_dir(&self) -> Option<PathBuf> {
        let named = self.line.value("project");
        if !self.line.runs(&["agent"]) {
            return Some(expand(named.unwrap_or(".")));
        }
        // `chasm agent` takes a project's name, and an agent's own worktree
        // before the current directory.
        match named {
            Some(name) => index()?.into_iter().find_map(|row| match row {
                Row::Project(p) if p.name == name => Some(p.root.into()),
                _ => None,
            }),
            None => Some(
                std::env::var_os(chasm_core::WORKTREE_ENV)
                    .filter(|w| !w.is_empty())
                    .map_or_else(|| ".".into(), PathBuf::from),
            ),
        }
    }

    fn catalog(&self) -> Option<(chasm_catalog::Tools, chasm_catalog::Catalog)> {
        let tools = chasm_catalog::Tools::inherit();
        let catalog = chasm_catalog::Catalog::load(&tools, &self.project_dir()?).ok()?;
        Some((tools, catalog))
    }

    fn revisions(&self, wanted: impl Fn(RevisionKind) -> bool) -> Option<Found> {
        let (tools, catalog) = self.catalog()?;
        let found = chasm_worktree::list::revisions(&tools, &catalog.project).ok()?;
        let found = found.into_iter().filter(|r| wanted(r.kind));
        Some(found.map(|r| (r.name, r.subject)).collect())
    }

    /// The project's worktrees by directory name, or by branch once no
    /// directory's name fits; with `main`, the main one as `main`.
    fn local_worktrees(&self, main: bool) -> Option<Found> {
        let (_, catalog) = self.catalog()?;
        let linked = &catalog.worktrees[1..];
        let branch = |w: &chasm_catalog::Worktree| w.branch_name().map(str::to_owned);
        let mut found: Found = (linked.iter())
            .filter_map(|w| {
                let name = w.path.file_name()?.to_str()?.to_owned();
                Some((name, branch(w).unwrap_or_else(|| "(detached)".into())))
            })
            .collect();
        if main {
            found.push(("main".into(), "The main worktree".into()));
        }
        if !found.iter().any(|(name, _)| name.starts_with(self.typed)) {
            found = (linked.iter())
                .filter_map(|w| Some((branch(w)?, w.path.display().to_string())))
                .collect();
        }
        Some(found)
    }

    fn snapshots(&self) -> Option<Found> {
        let (tools, catalog) = self.catalog()?;
        let found = chasm_worktree::snapshot::list(&tools, &catalog.project.root).ok()?;
        let now = chasm_core::clock::now_ms();
        Some(
            (found.into_iter())
                .filter(|s| now - s.removed_ms < SNAPSHOT_MS)
                .map(|s| {
                    let name = s.reference.strip_prefix(chasm_worktree::snapshot::PREFIX);
                    let branch = s.branch.as_deref().unwrap_or("(detached)");
                    let help = format!("{branch}, removed {} ago", age(now - s.removed_ms));
                    (name.unwrap_or(&s.reference).to_owned(), help)
                })
                .collect(),
        )
    }

    /// The pull requests chasmd knows of the project's worktrees: listing
    /// the others would have it ask GitHub.
    fn pull_requests(&self) -> Option<Found> {
        let (_, catalog) = self.catalog()?;
        let root = catalog.project.root.to_str()?.to_owned();
        let rows = index()?;
        let project = rows.iter().find_map(|row| match row {
            Row::Project(p) if p.root == root => Some(p.id.clone()),
            _ => None,
        })?;
        let mut found = Vec::new();
        for row in rows {
            if let Row::Worktree(w) = row
                && w.project == project
                && let Some(pr) = w.pr
            {
                found.push((pr.number.to_string(), w.branch.unwrap_or(w.path)));
            }
        }
        Some(found)
    }

    fn project_paths(&self) -> Option<Found> {
        let rows = index()?.into_iter();
        Some(
            rows.filter_map(|row| match row {
                Row::Project(p) => Some((p.root.clone(), p.display_name().to_owned())),
                _ => None,
            })
            .collect(),
        )
    }

    fn worktree_paths(&self) -> Option<Found> {
        let rows = index()?.into_iter();
        Some(
            rows.filter_map(|row| match row {
                Row::Worktree(w) => Some((w.path, w.branch.unwrap_or_default())),
                _ => None,
            })
            .collect(),
        )
    }

    /// The harness the line starts, or runs its session on.
    fn harness(&self, preset: Option<&AgentPreset>, rows: &[Row]) -> Option<Harness> {
        if let Some(harness) = self.line.value("harness") {
            return Harness::parse(harness);
        }
        let of = |id: SessionId| {
            rows.iter().find_map(|row| match row {
                Row::Session(s) if s.id == id => Some(s.harness),
                _ => None,
            })
        };
        if let Some(session) = self.line.value("session") {
            return of(session.parse().ok()?);
        }
        (preset.and_then(|p| p.harness))
            .or_else(|| of(crate::agent::me()?))
            .or_else(|| crate::config::default_harness(&channel()?).ok()?)
            .or(Some(Harness::Claude))
    }

    /// The harness, and the models one of its latest sessions listed.
    fn listed(&self, rows: &[Row]) -> Option<(Harness, Option<AgentPreset>, Vec<ModelOption>)> {
        let preset = (self.line.value("preset"))
            .and_then(|name| crate::config::agent_preset(&channel()?, name).ok());
        let harness = self.harness(preset.as_ref(), rows)?;
        let agents = Agents::of(rows);
        let named = self.line.value("session");
        let named = |a: &Agent| named.is_some_and(|s| s == a.id().to_string());
        let run = |a: &Agent| a.summary.role == SessionRole::AutomationRun {};
        let mut latest: Vec<&Agent> = (agents.agents.iter())
            .filter(|a| a.summary.harness == harness && (named(a) || !run(a)))
            .collect();
        latest.sort_by_key(|a| (!named(a), -a.summary.last_activity_ms));
        let models = (latest.into_iter())
            .filter(|a| !matches!(a.summary.status, SessionStatus::New {}))
            .take(MODEL_SESSIONS)
            .filter_map(|a| Some(live(a)?.state.models))
            .find(|models| !models.is_empty());
        Some((harness, preset, models.unwrap_or_default()))
    }

    fn models(&self) -> Option<Found> {
        let rows = index()?;
        let (harness, _, listed) = self.listed(&rows)?;
        if !listed.is_empty() {
            let named = |m: ModelOption| (m.id, m.description.unwrap_or(m.name));
            return Some(listed.into_iter().map(named).collect());
        }
        // Nothing listed them: the ones sessions were given.
        let mut seen = HashSet::new();
        let used = rows.into_iter().filter_map(|row| match row {
            Row::Session(s)
                if s.harness == harness && s.role != (SessionRole::AutomationRun {}) =>
            {
                s.model
            }
            _ => None,
        });
        Some(
            used.filter(|m| seen.insert(m.clone()))
                .map(|m| (m, "Used before".into()))
                .collect(),
        )
    }

    fn efforts(&self) -> Option<Found> {
        // The harness's own are known without chasmd.
        let rows = index().unwrap_or_default();
        let (harness, preset, listed) = self.listed(&rows)?;
        let model = (self.line.value("model").map(str::to_owned))
            .or_else(|| preset.and_then(|p| p.model))
            .and_then(|m| ModelOption::find(&listed, &m))
            .or_else(|| listed.iter().find(|m| m.default));
        let efforts: Vec<String> = match model {
            Some(model) if !model.efforts.is_empty() => model.efforts.clone(),
            _ => harness.efforts().iter().map(|e| e.to_string()).collect(),
        };
        Some(efforts.into_iter().map(|e| (e, String::new())).collect())
    }

    /// The open terminals, this worktree's first.
    fn terminals(&self) -> Option<Found> {
        let rows = index()?;
        let here = here(self.line, &rows);
        let mut terminals: Vec<&TerminalRow> = (rows.iter())
            .filter_map(|row| match row {
                Row::Terminal(t) if t.kind != TerminalKind::CommandPopup => Some(t),
                _ => None,
            })
            .collect();
        terminals.sort_by_key(|t| (Some(&t.worktree) != here.as_ref(), -t.last_activity_ms));
        Some(
            (terminals.into_iter())
                .map(|t| {
                    let place = handle(&t.worktree.path).unwrap_or_default();
                    (t.id.to_string(), format!("{} in {place}", terminal_name(t)))
                })
                .collect(),
        )
    }

    /// The panes, tabs or dividers of the line's worktree.
    fn layout(&self, values: Values) -> Option<Found> {
        let rows = index()?;
        let here = here(self.line, &rows)?;
        let TopicSnapshot::Workspace { rows: layouts, .. } = snapshot(Topic::Workspace {})? else {
            return None;
        };
        let layout = layouts.into_iter().find_map(|row| match row {
            Row::WorktreeLayout(l) if l.worktree == here => Some(l),
            _ => None,
        })?;
        Some(places(&layout, &rows, values, self.line.value("window")))
    }

    /// The docs' pages, or a page's sections once a `#` is typed.
    fn docs(&self) -> Found {
        let pages = chasm_docs::PAGES.iter();
        match self.typed.split_once('#') {
            None => pages
                .map(|p| (p.slug.to_owned(), p.title.to_owned()))
                .collect(),
            Some((slug, _)) => pages
                .filter(|p| p.slug == slug)
                .flat_map(|p| p.sections())
                .map(|(anchor, heading)| (format!("{slug}#{anchor}"), heading))
                .collect(),
        }
    }

    /// What the live state of the session given to `chasm ctl act` names.
    fn of_session(&self, values: Values) -> Option<Found> {
        let live = self.agent_live("session")?;
        let state = &live.state;
        let cut = |text: &str| one_line(text, TITLE_MAX);
        Some(match values {
            Values::Run => {
                let asked = state.open_requests.iter().map(|r| r.id.run);
                let mut runs: Vec<u32> = asked.map(|r| r.0).collect();
                runs.extend(state.last_turn.map(|t| t.run.0));
                runs.dedup();
                runs.iter()
                    .map(|r| (r.to_string(), String::new()))
                    .collect()
            }
            Values::Turn => (state.last_turn.iter())
                .map(|t| (t.n.to_string(), "The latest turn".into()))
                .collect(),
            Values::Request => (state.open_requests.iter())
                .map(|r| (r.id.provider.clone(), request_text(&r.req)))
                .collect(),
            Values::Task => (state.tasks.iter())
                .map(|t| (t.id.0.clone(), cut(&t.description)))
                .collect(),
            Values::Queued => (live.queued.iter())
                .map(|q| (q.action.to_string(), cut(&q.text)))
                .collect(),
            Values::QueuedEdit => (live.edit.iter())
                .map(|e| (e.id.to_string(), cut(&e.draft.text)))
                .collect(),
            Values::Stashed => (live.stash.iter())
                .map(|s| (s.id.to_string(), cut(&s.text)))
                .collect(),
            Values::Intent => (live.outbox.iter())
                .map(|o| (o.intent_id.clone(), String::new()))
                .collect(),
            _ => return None,
        })
    }
}

fn channel() -> Option<ChannelPaths> {
    ChannelPaths::current().ok()
}

fn connect() -> Option<Session> {
    Session::connect_with_timeout(&channel()?, left()).ok()
}

/// What the running chasmd says of `topic` now.
fn snapshot(topic: Topic) -> Option<TopicSnapshot> {
    connect()?.snapshot(topic, left()).ok()
}

fn fetch(what: FetchReq) -> Option<FetchBody> {
    connect()?.fetch_with_timeout(what, left()).ok()?.ok()
}

fn index() -> Option<Vec<Row>> {
    match snapshot(Topic::Index {})? {
        TopicSnapshot::Index { rows } => Some(rows),
        _ => None,
    }
}

fn jobs() -> Option<Vec<Job>> {
    match snapshot(Topic::Jobs {})? {
        TopicSnapshot::Jobs { snapshot } => Some(snapshot.jobs),
        _ => None,
    }
}

/// `agent`'s live state. One that never ran has none worth asking for:
/// chasmd would run its harness to list its commands.
fn live(agent: &Agent) -> Option<LiveSnapshot> {
    if matches!(agent.summary.status, SessionStatus::New {}) {
        return None;
    }
    let session = agent.id();
    match snapshot(Topic::Live { session })? {
        TopicSnapshot::Live { live } => Some(*live),
        _ => None,
    }
}

/// `path` with a leading `~/` as the shell would have expanded it.
fn expand(path: &str) -> PathBuf {
    let home = path.strip_prefix("~/").zip(chasm_core::os::home_dir());
    home.map_or_else(|| path.into(), |(rest, home)| home.join(rest))
}

fn title(agent: &Agent) -> String {
    let title = agent.summary.title.as_deref().unwrap_or_default();
    match title.trim().is_empty() {
        true => chasm_model::UNTITLED.to_owned(),
        false => one_line(title, TITLE_MAX),
    }
}

/// A program's name alone: its arguments may hold a secret.
fn program(job: &Job) -> String {
    let first = job.command.split_whitespace().next().unwrap_or_default();
    let name = handle(first).unwrap_or(first).to_owned();
    match (&job.worktree, &job.owner) {
        (Some(w), _) => format!("{name} in {}", handle(&w.path).unwrap_or(&w.path)),
        (None, JobOwner::Stray {}) => format!("{name}, not chasm's"),
        (None, _) => name,
    }
}

fn terminal_name(t: &TerminalRow) -> String {
    let named = t.command.as_ref().and_then(|c| c.name.clone());
    let name = named
        .or_else(|| t.title.clone())
        .or_else(|| t.foreground.clone());
    let name = name.filter(|n| !n.trim().is_empty());
    name.map_or_else(|| "Shell".into(), |n| one_line(&n, TITLE_MAX))
}

fn preset_text(preset: &AgentPreset) -> String {
    let harness = preset.harness.map(|h| h.as_str().to_owned());
    let parts = [harness, preset.model.clone(), preset.effort.clone()];
    parts.into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

fn request_text(request: &chasm_model::Request) -> String {
    use chasm_model::Request;
    match request {
        Request::Approval { tool, .. } => format!("Allow {tool}?"),
        Request::Question { questions } => (questions.first())
            .map(|q| one_line(&q.question, TITLE_MAX))
            .unwrap_or_default(),
        _ => String::new(),
    }
}

fn numbered(requests: Vec<chasm_model::OpenRequest>) -> Found {
    let requests = requests.iter().enumerate();
    requests
        .map(|(i, r)| ((i + 1).to_string(), request_text(&r.req)))
        .collect()
}

/// The worktrees `wanted`, as `chasm agent` names them: by directory name,
/// after the project's if two share it, else by path.
fn worktree_names(rows: &[Row], wanted: impl Fn(&WorktreeRow) -> bool) -> Found {
    let projects: HashMap<_, _> = (rows.iter())
        .filter_map(|row| match row {
            Row::Project(p) => Some((&p.id, p.name.as_str())),
            _ => None,
        })
        .collect();
    let worktrees: Vec<&WorktreeRow> = (rows.iter())
        .filter_map(|row| match row {
            Row::Worktree(w) => Some(w),
            _ => None,
        })
        .collect();
    let names = |w: &WorktreeRow| {
        let name = handle(&w.path)?.to_owned();
        let project = projects.get(&w.project)?;
        Some((format!("{project}:{name}"), name))
    };
    let mut count: HashMap<String, usize> = HashMap::new();
    for (long, short) in worktrees.iter().filter_map(|w| names(w)) {
        *count.entry(long).or_default() += 1;
        *count.entry(short).or_default() += 1;
    }
    let mut found: Vec<(bool, String, String)> = Vec::new();
    for w in worktrees.into_iter().filter(|w| wanted(w)) {
        let Some((long, short)) = names(w) else {
            continue;
        };
        // A colon in it reads as a project's name before one.
        let value = match (count[&short], count[&long]) {
            (1, _) if !short.contains(':') => short,
            (_, 1) if long.matches(':').count() == 1 => long,
            _ => w.path.clone(),
        };
        found.push((w.main, value, w.branch.clone().unwrap_or_default()));
    }
    found.sort_by_key(|(main, ..)| *main);
    found.into_iter().map(|(_, v, h)| (v, h)).collect()
}

/// The worktree the line names, else the caller's: `CHASM_WORKTREE`, else
/// the one holding the current directory.
fn here(line: &Line, rows: &[Row]) -> Option<WorktreeRef> {
    let path = (line.value("worktree").map(expand))
        .or_else(|| {
            let set = std::env::var_os(chasm_core::WORKTREE_ENV);
            set.filter(|w| !w.is_empty()).map(PathBuf::from)
        })
        .unwrap_or_else(|| ".".into());
    let path = chasm_core::os::canonicalize(&path).ok()?;
    Agents::of(rows).worktree_holding(Path::new(&path)).cloned()
}

/// The panes, tabs or dividers of `layout`, of tab `window` alone if
/// given.
fn places(layout: &WorktreeLayout, rows: &[Row], values: Values, window: Option<&str>) -> Found {
    let bound = |binding: &Binding| -> String {
        rows.iter()
            .find_map(|row| match (row, binding) {
                (Row::Session(s), Binding::Agent { session }) if s.id == *session => Some(
                    (s.title.as_deref())
                        .map_or(chasm_model::UNTITLED.into(), |t| one_line(t, TITLE_MAX)),
                ),
                (Row::Terminal(t), Binding::Terminal { terminal }) if t.id == *terminal => {
                    Some(terminal_name(t))
                }
                _ => None,
            })
            .unwrap_or_default()
    };
    fn walk(node: &Node, visit: &mut impl FnMut(&Node)) {
        visit(node);
        if let Node::Split { first, second, .. } = node {
            walk(first, visit);
            walk(second, visit);
        }
    }
    let mut found = Vec::new();
    for w in &layout.windows {
        if values != Values::Window && window.is_some_and(|id| id != w.id.to_string()) {
            continue;
        }
        let mut names = Vec::new();
        walk(&w.root, &mut |node| match node {
            Node::Leaf {
                pane,
                binding,
                name,
            } => {
                let name = name.clone().unwrap_or_else(|| bound(binding));
                if values == Values::Pane {
                    found.push((pane.to_string(), name.clone()));
                }
                names.push(name);
            }
            Node::Split { divider, axis, .. } => {
                if values == Values::Divider {
                    found.push((divider.to_string(), format!("{axis:?}")));
                }
            }
        });
        if values == Values::Window {
            let name = w.name.clone().unwrap_or_else(|| names.join(", "));
            found.push((w.id.to_string(), name));
        }
    }
    found
}
