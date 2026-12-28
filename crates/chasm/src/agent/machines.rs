//! The machines whose automations `chasm automation` reaches: this one
//! through its chasmd, and the others the app knows through the app.

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use chasm_client::ctl::{Request, Response, Session};
use chasm_core::channel::ChannelPaths;
use chasm_core::text::shell_quote;
use chasm_model::{ActionId, SessionId};
use chasm_protocol::{
    ActResult, Action, AttentionReason, AutomationRow, Created, FetchBody, FetchError, FetchReq,
    Machine, MachineAnswer, MachineAsk, MachineCall, ProjectId, ProjectKind, ProjectRow, Row,
};

use super::{Ctx, rejection};

/// How long the app has to say which machines it knows, which takes it no
/// asking.
const LIST_WAIT: Duration = Duration::from_secs(5);

/// A machine's automations and projects.
pub(super) struct Listed {
    pub projects: Vec<ProjectRow>,
    pub automations: Vec<AutomationRow>,
    /// The chats of runs that wait for the user, and what for.
    pub asking: BTreeMap<SessionId, AttentionReason>,
    /// When the usage limit that a run's chat waits out resets.
    pub limited: BTreeMap<SessionId, i64>,
    /// Another machine than this one.
    pub on: Option<On>,
}

/// Another machine, reached through the app.
pub(super) struct On {
    id: String,
    pub name: String,
    /// [`Machine::away`].
    pub away: Option<String>,
    pub known_ms: Option<i64>,
}

/// An automation and the machine it belongs to.
#[derive(Clone, Copy)]
pub(super) struct Found<'a> {
    pub row: &'a AutomationRow,
    pub on: &'a Listed,
}

/// Every machine, this one first.
pub(super) struct Machines {
    all: Vec<Listed>,
    known: Vec<Machine>,
    /// Why no other machine is known of.
    pub alone: Option<String>,
}

fn ask(
    paths: &ChannelPaths,
    id: ActionId,
    ask: MachineAsk,
) -> std::result::Result<MachineAnswer, String> {
    let wait = matches!(ask, MachineAsk::List {}).then_some(LIST_WAIT);
    let request = Request::Machines(Box::new(MachineCall { id, ask }));
    let mut session =
        Session::connect(paths).map_err(|e| format!("chasmd can't be reached ({e})"))?;
    let answer = match wait {
        Some(wait) => session.request_with_timeout(&request, wait),
        None => session.request(&request),
    };
    match answer {
        Ok(Response::Machines(answer)) => Ok(*answer),
        Ok(Response::Error(e)) => Err(e),
        Ok(other) => Err(crate::unexpected("response", other).to_string()),
        Err(_) if wait.is_some() => Err("the app didn't answer in time".into()),
        Err(e) => Err(format!("chasmd didn't answer ({e})")),
    }
}

impl Machines {
    pub(super) fn all(ctx: &mut Ctx<'_>) -> Result<Self> {
        let here = Listed::here(ctx)?;
        let id = chasm_client::new_action_id();
        let (known, alone) = match ask(ctx.paths, id, MachineAsk::List {}) {
            Ok(MachineAnswer::Machines { machines }) => (machines, None),
            Ok(other) => bail!(crate::unexpected("answer", other)),
            Err(why) => (Vec::new(), Some(why)),
        };
        let others = known.iter().filter(|m| !m.here).map(Listed::of);
        Ok(Self {
            all: std::iter::once(here).chain(others).collect(),
            known,
            alone,
        })
    }

    pub(super) fn here(&self) -> &Listed {
        &self.all[0]
    }

    /// Every automation, oldest first, each on the machine it belongs to.
    pub(super) fn automations(&self) -> Vec<Found<'_>> {
        let mut found: Vec<_> = (self.all.iter())
            .flat_map(|on| on.automations.iter().map(move |row| Found { row, on }))
            .collect();
        found.sort_by(|a, b| a.row.id.cmp(&b.row.id));
        found
    }

    /// The machine called `name`.
    pub(super) fn named(&self, name: &str) -> Result<&Listed> {
        let machine = match Machine::called(&self.known, name).as_slice() {
            [one] => *one,
            [] => {
                if let Some(why) = &self.alone {
                    // Its own name needs no app.
                    let own = chasm_core::remote::hostname();
                    if own.is_some_and(|own| {
                        let own = own.to_lowercase();
                        let name = name.trim().to_lowercase();
                        name == own || own.strip_suffix(".local") == Some(name.as_str())
                    }) {
                        return Ok(self.here());
                    }
                    bail!("{name} can't be reached: {why}");
                }
                let names: Vec<_> = self.known.iter().map(|m| m.name.as_str()).collect();
                bail!(
                    "no machine is called {name:?}; there are: {}",
                    names.join(", ")
                )
            }
            several => {
                let ids: Vec<_> = (several.iter())
                    .map(|m| format!("  {}  {}", m.id, m.name))
                    .collect();
                bail!(
                    "{name:?} names several machines; use the ID:\n{}",
                    ids.join("\n")
                )
            }
        };
        let listed = (self.all.iter())
            .find(|l| l.on.as_ref().map(|on| &on.id) == (!machine.here).then_some(&machine.id))
            .expect("made from what is known");
        Ok(listed)
    }

    /// The automation `which` names, by ID, the start of one, or name.
    fn find(&self, which: &str) -> Result<Option<Found<'_>>> {
        let all = self.automations();
        if let Some(found) = all.iter().find(|f| f.row.id.0 == which) {
            return Ok(Some(*found));
        }
        let mut found = self.called(which);
        if found.is_empty() && which.len() >= 6 {
            let start = which.to_ascii_uppercase();
            found = all;
            found.retain(|f| f.row.id.0.starts_with(&start));
        }
        match found.as_slice() {
            [] => Ok(None),
            [one] => Ok(Some(*one)),
            several => {
                let ids: Vec<_> = (several.iter())
                    .map(|f| {
                        let (id, place) = (&f.row.id.0, f.on.place(&f.row.project));
                        format!("  {id}  {}  {place} · {}", f.row.name, f.row.repeat.text())
                    })
                    .collect();
                bail!(
                    "{which:?} names several automations; use the ID:\n{}",
                    ids.join("\n")
                )
            }
        }
    }

    pub(super) fn get(&self, which: &str) -> Result<Found<'_>> {
        self.find(which)?.ok_or_else(|| {
            let away = self.away().map(|(name, away)| format!("{name} {away}"));
            let away: Vec<_> = away.collect();
            let unseen = match &self.alone {
                Some(why) => format!(" on this machine, and others can't be asked: {why}"),
                None if away.is_empty() => String::new(),
                None => format!(" is known, but {}", away.join(", ")),
            };
            anyhow!("no automation {which:?}{unseen}; `chasm automation list` shows them")
        })
    }

    /// [`Self::get`] for one to act on, whose machine can be asked now.
    pub(super) fn to_act_on(&self, which: &str) -> Result<Found<'_>> {
        let found = self.get(which)?;
        found.on.connected()?;
        Ok(found)
    }

    /// The machines that can't be asked now, and why.
    fn away(&self) -> impl Iterator<Item = (&str, &str)> {
        self.all.iter().filter_map(Listed::away)
    }

    /// What a list of the automations leaves out.
    pub(super) fn left_out(&self) -> Vec<String> {
        let alone = self.alone.iter();
        alone
            .map(|why| format!("only this machine's automations are known: {why}"))
            .chain((self.all.iter()).filter_map(|listed| {
                let (name, away) = listed.away()?;
                let known = listed.on.as_ref()?.known_ms.is_some();
                listed.automations.is_empty().then(|| match known {
                    true => format!("{name} {away}; it had no automations when last seen"),
                    false => format!("{name} {away}; its automations aren't known"),
                })
            }))
            .collect()
    }

    fn called(&self, name: &str) -> Vec<Found<'_>> {
        let name = name.trim().to_lowercase();
        let mut found = self.automations();
        found.retain(|f| f.row.name.to_lowercase() == name);
        found
    }

    /// The command that shows `row`: by its name, or its ID if others have
    /// that name too.
    pub(super) fn show_command(&self, row: &AutomationRow) -> String {
        let alone = self.called(&row.name).iter().all(|f| f.row.id == row.id);
        let which = if alone { &row.name } else { &row.id.0 };
        // One that starts with a dash is no flag after `--`.
        let dashes = if which.starts_with('-') { "-- " } else { "" };
        format!("`chasm automation show {dashes}{}`", shell_quote(which))
    }
}

impl Listed {
    /// This machine.
    fn here(ctx: &mut Ctx<'_>) -> Result<Self> {
        let (mut projects, mut automations) = (Vec::new(), Vec::new());
        let rows = ctx.chasmd.index()?;
        let asking = chasm_protocol::asking(rows.iter());
        let limited = chasm_protocol::limited(rows.iter());
        for row in rows {
            match row {
                Row::Project(p) => projects.push(p),
                Row::Automation(a) => automations.push(*a),
                _ => {}
            }
        }
        Ok(Self {
            projects,
            automations,
            asking,
            limited,
            on: None,
        })
    }

    fn of(machine: &Machine) -> Self {
        Self {
            projects: machine.projects.clone(),
            automations: machine.automations.clone(),
            asking: machine.asking.clone(),
            limited: machine.limited.clone(),
            on: Some(On {
                id: machine.id.clone(),
                name: machine.name.clone(),
                away: machine.away.clone(),
                known_ms: machine.known_ms,
            }),
        }
    }

    /// Its name and why it can't be asked now, if it can't.
    pub(super) fn away(&self) -> Option<(&str, &str)> {
        let on = self.on.as_ref()?;
        Some((&on.name, on.away.as_deref()?))
    }

    /// Fails unless it can be asked now.
    pub(super) fn connected(&self) -> Result<()> {
        match self.away() {
            Some((name, away)) => bail!("{name} {away}"),
            None => Ok(()),
        }
    }

    pub(super) fn project(&self, id: &ProjectId) -> Option<&ProjectRow> {
        self.projects.iter().find(|p| p.id == *id)
    }

    /// The project's name, with the machine's unless it is this one.
    pub(super) fn place(&self, project: &ProjectId) -> String {
        let name = (self.project(project)).map_or(project.0.as_str(), |p| p.display_name());
        format!("{name}{}", self.suffix())
    }

    /// " on devbox", for another machine.
    pub(super) fn suffix(&self) -> String {
        (self.on.as_ref()).map_or_else(String::new, |on| format!(" on {}", on.name))
    }

    /// The project `which` names; of several, the one in `profile`.
    pub(super) fn project_named(&self, which: &str, profile: Option<&str>) -> Result<&ProjectRow> {
        let path = match self.on {
            None => std::fs::canonicalize(which).ok(),
            Some(_) => None,
        };
        let lower = which.to_lowercase();
        let found = (self.projects.iter())
            .filter(|p| {
                p.id.0 == which
                    || p.root == which
                    || p.name.to_lowercase() == lower
                    || p.display_name().to_lowercase() == lower
                    || (p.kind == ProjectKind::Home && lower == "home")
                    || path
                        .as_ref()
                        .is_some_and(|path| path.as_os_str() == p.root.as_str())
            })
            .collect();
        self.one_project(&format!("{which:?}"), found, profile)
    }

    /// The project here that `other`, one of another machine, is: the one of
    /// its repository, else of its name.
    pub(super) fn project_like(
        &self,
        other: &ProjectRow,
        profile: Option<&str>,
    ) -> Result<&ProjectRow> {
        let url = |p: &ProjectRow| {
            let github = p.github.as_ref()?;
            Some(github.url.trim_end_matches('/').to_lowercase())
        };
        let kin = |p: &&ProjectRow| p.kind == other.kind;
        let mut found: Vec<_> = (self.projects.iter())
            .filter(kin)
            .filter(|p| p.kind == ProjectKind::Home || (url(p).is_some() && url(p) == url(other)))
            .collect();
        if found.is_empty() {
            let named = |p: &&ProjectRow| {
                p.name.eq_ignore_ascii_case(&other.name)
                    // Known to be another repository.
                    && !(url(p).is_some() && url(other).is_some())
            };
            found = self.projects.iter().filter(kin).filter(named).collect();
        }
        self.one_project(&format!("{:?}", other.display_name()), found, profile)
    }

    fn one_project<'a>(
        &self,
        which: &str,
        mut found: Vec<&'a ProjectRow>,
        profile: Option<&str>,
    ) -> Result<&'a ProjectRow> {
        if found.len() > 1 && found.iter().any(|p| p.profile.as_deref() == profile) {
            found.retain(|p| p.profile.as_deref() == profile);
        }
        match found.as_slice() {
            [one] => Ok(one),
            [] => {
                let mut names: Vec<_> = self.projects.iter().map(|p| p.display_name()).collect();
                names.sort_unstable();
                let here = match &self.on {
                    Some(on) => format!("on {}", on.name),
                    None => "here".into(),
                };
                bail!(
                    "no project {which} {here}; name one with --project, there are: {}",
                    names.join(", ")
                )
            }
            several => {
                let ids: Vec<_> = (several.iter())
                    .map(|p| format!("  {}  {}", p.id.0, p.root))
                    .collect();
                bail!(
                    "{which} names several projects{}; use the ID with --project:\n{}",
                    self.suffix(),
                    ids.join("\n")
                )
            }
        }
    }

    pub(super) fn fetch(
        &self,
        ctx: &mut Ctx<'_>,
        what: FetchReq,
    ) -> Result<std::result::Result<FetchBody, FetchError>> {
        let Some(on) = &self.on else {
            return ctx.chasmd.fetch(what);
        };
        let machine = on.id.clone();
        let id = chasm_client::new_action_id();
        match ask(ctx.paths, id, MachineAsk::Fetch { machine, what }) {
            Ok(MachineAnswer::Fetched { body }) => Ok(body),
            Ok(other) => bail!(crate::unexpected("answer", other)),
            Err(why) => bail!("{} can't be asked: {why}", on.name),
        }
    }

    /// Does `action` there, failing with why it wasn't done or isn't known to
    /// have been.
    pub(super) fn act(&self, ctx: &mut Ctx<'_>, action: Action) -> Result<Option<Created>> {
        self.answer(ctx, action)?.map_err(|why| anyhow!(why))
    }

    /// What came of `action` there, or why it was refused. Fails if that
    /// isn't known.
    pub(super) fn answer(
        &self,
        ctx: &mut Ctx<'_>,
        action: Action,
    ) -> Result<std::result::Result<Option<Created>, String>> {
        let id = chasm_client::new_action_id();
        let result = match &self.on {
            None => ctx.chasmd.act_with_id(id, action)?,
            Some(on) => {
                let machine = on.id.clone();
                match ask(ctx.paths, id, MachineAsk::Act { machine, action }) {
                    Ok(MachineAnswer::Acted { result }) => result,
                    Ok(other) => bail!(crate::unexpected("answer", other)),
                    Err(why) => bail!(
                        "{why}. {} may or may not have done it: look with `chasm automation list`",
                        on.name
                    ),
                }
            }
        };
        Ok(match result {
            ActResult::Done { created, .. } => Ok(created),
            ActResult::Rejected { reason } => Err(rejection(&reason).to_string()),
        })
    }
}
