use super::*;

/// Columns `mode` and `effort` of `sessions`, each while its current run
/// hasn't been given it: once given, the agent's own report says what is
/// in force, and it may have left it since.
pub(super) fn pending_choices_sql() -> String {
    let given = |setting: &str| {
        IntentId::setting_sql(
            setting,
            "sessions.session_id",
            "sessions.current_run",
            &format!("sessions.{setting}_action"),
        )
    };
    let (mode, effort) = (given("mode"), given("effort"));
    format!(
        "CASE WHEN NOT EXISTS (SELECT 1 FROM outbox o WHERE o.intent_id = {mode}) \
         THEN sessions.mode END, \
         CASE WHEN NOT EXISTS (SELECT 1 FROM outbox o WHERE o.intent_id = {effort}) \
         THEN sessions.effort END"
    )
}

/// The columns of `projects` [`project_row`] reads, in its order.
pub(crate) const PROJECT_COLUMNS: &str = "project_id, name, root, common_git_dir, last_harness, profile_id, kind, renamed, icon, \
     muted, env_hint_hidden";

/// The effort a session starts on: what the harness's settings name,
/// `read`, and what the agent answered of its own, `asked`, while it
/// listed its commands. Claude's answer counts everything its settings
/// say and more, its organization's limits and its model's default, so
/// it leads; another agent's only gives the model's default.
pub(crate) fn start_effort(
    harness: Harness,
    read: Option<Preset>,
    asked: Option<String>,
) -> Option<Preset> {
    match (read, asked) {
        (Some(Preset::Set { .. }), Some(value)) if harness == Harness::Claude => {
            Some(Preset::Set { value })
        }
        (read @ Some(Preset::Set { .. }), _) | (read, None) => read,
        (_, Some(value)) => Some(Preset::Fallback { value }),
    }
}

/// A project's row, from a query of [`PROJECT_COLUMNS`].
pub(crate) fn project_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ProjectRow> {
    Ok(ProjectRow {
        former: Vec::new(),
        worktrees_unread: false,
        images_unread: false,
        id: ProjectId(r.get(0)?),
        kind: crate::folder::kind_of(&r.get::<_, String>(6)?),
        name: r.get(1)?,
        renamed: r.get(7)?,
        root: r.get(2)?,
        common_git_dir: r.get(3)?,
        last_harness: last_harness(r, 4)?,
        profile: r.get(5)?,
        icon: icon(r, 8)?,
        muted: r.get(9)?,
        env_hint_hidden: r.get(10)?,
        images: Vec::new(),
        github: None,
    })
}

/// Column `idx` of `row`, a `projects.icon`. One this chasmd can't read is
/// as good as none.
pub(super) fn icon(row: &rusqlite::Row<'_>, idx: usize) -> rusqlite::Result<Option<ProjectIcon>> {
    let stored: Option<String> = row.get(idx)?;
    Ok(stored.and_then(|json| serde_json::from_str(&json).ok()))
}

/// Every registered project.
pub fn projects(db: &Connection) -> rusqlite::Result<Vec<ProjectRow>> {
    let mut stmt = db.prepare(&format!(
        "SELECT {PROJECT_COLUMNS} FROM projects ORDER BY created_at"
    ))?;
    stmt.query_map([], project_row)?.collect()
}

/// One registered project by ID, if it still exists.
pub(super) fn project_by_id(
    db: &Connection,
    id: &ProjectId,
) -> rusqlite::Result<Option<ProjectRow>> {
    db.query_row(
        &format!("SELECT {PROJECT_COLUMNS} FROM projects WHERE project_id = ?1"),
        [&id.0],
        project_row,
    )
    .optional()
}

/// Column `idx` of `row`, a `projects.last_harness`.
pub(crate) fn last_harness(
    row: &rusqlite::Row<'_>,
    idx: usize,
) -> rusqlite::Result<Option<Harness>> {
    Ok(row
        .get::<_, Option<String>>(idx)?
        .and_then(|name| Harness::parse(&name)))
}

/// Column `idx` of `row`, a `sessions.ask_approvals`.
pub(super) fn approvals(row: &rusqlite::Row<'_>, idx: usize) -> rusqlite::Result<ApprovalMode> {
    Ok(if row.get(idx)? {
        ApprovalMode::Ask
    } else {
        ApprovalMode::Skip
    })
}

/// What the user chose for a session's next turns: `sessions.model`,
/// and `mode` and `effort` while still to be given.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Chosen {
    pub(super) model: Option<String>,
    pub(super) mode: Option<AgentMode>,
    pub(super) effort: Option<String>,
}

/// Columns `model`, `mode` and `effort` of `row`. A mode chasm doesn't
/// know is none.
pub(super) fn chosen(
    row: &rusqlite::Row<'_>,
    model: usize,
    mode: usize,
    effort: usize,
) -> rusqlite::Result<Chosen> {
    let mode: Option<String> = row.get(mode)?;
    Ok(Chosen {
        model: row.get(model)?,
        mode: mode.as_deref().and_then(AgentMode::parse),
        effort: row.get(effort)?,
    })
}

/// Columns `ran` and `ask` of `row`, `sessions.run_ask_approvals` and
/// `sessions.ask_approvals`: the mode the current run was launched with,
/// if it isn't the session's.
pub(super) fn run_approvals(
    row: &rusqlite::Row<'_>,
    ask: usize,
    ran: usize,
) -> rusqlite::Result<Option<ApprovalMode>> {
    let ask: bool = row.get(ask)?;
    let ran: Option<bool> = row.get(ran)?;
    Ok(ran.filter(|ran| *ran != ask).map(|ran| match ran {
        true => ApprovalMode::Ask,
        false => ApprovalMode::Skip,
    }))
}

/// The profiles config.yaml sets, with whether each can start each
/// harness's agents.
pub(super) fn profiles(
    config: &chasm_config::Config,
    logins: &Arc<crate::signin::Logins>,
) -> Vec<ProfileRow> {
    let Some(profiles) = &config.profiles else {
        return Vec::new();
    };
    (profiles.iter())
        .map(|p| ProfileRow {
            id: p.id.clone(),
            label: p.label.clone(),
            color: p.color.clone(),
            roots: (p.roots.iter())
                .map(|r| r.to_string_lossy().into_owned())
                .collect(),
            default: p.default,
            harnesses: harness_rows(crate::profile::Profile::resolve(config, &p.id), logins),
        })
        .collect()
}

/// Whether chasmd can start each harness's agents in the default profile.
pub(super) fn harnesses(
    config: &chasm_config::Config,
    logins: &Arc<crate::signin::Logins>,
) -> Vec<HarnessRow> {
    harness_rows(crate::profile::Profile::default_of(config), logins)
}

/// Whether chasmd can start each harness's agents in `profile`.
pub(super) fn harness_rows(
    profile: Result<crate::profile::Profile, String>,
    logins: &Arc<crate::signin::Logins>,
) -> Vec<HarnessRow> {
    Harness::ALL
        .into_iter()
        .map(|harness| match &profile {
            Ok(profile) => crate::harness::row(harness, profile, logins),
            Err(_) => HarnessRow {
                harness,
                availability: chasm_protocol::Availability::Missing {
                    path: String::new(),
                },
                sign_in: String::new(),
            },
        })
        .collect()
}

/// The profile whose session `session` is.
pub(super) fn session_profile(db: &Connection, session: &str) -> rusqlite::Result<String> {
    db.query_row(
        "SELECT profile_id FROM sessions WHERE session_id = ?1",
        [session],
        |r| r.get(0),
    )
}
