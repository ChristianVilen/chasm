//! Custom project display names: validation, normalization, and lookup.

use std::path::Path;

use chasm_protocol::{ProjectId, ProjectKind, Rejection};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::Shared;
use crate::publish::global::GlobalMsg;

/// A validated custom project name mutation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProjectName {
    Reset,
    Custom(String),
}

impl ProjectName {
    /// Parses a name from [`chasm_protocol::Action::RenameProject`], where a
    /// blank normalized string resets the override.
    pub(crate) fn from_action(raw: &str) -> Self {
        let normalized = normalize(raw);
        if normalized.is_empty() {
            Self::Reset
        } else {
            Self::Custom(normalized)
        }
    }

    /// Validates a non-empty CLI name argument, returning an error directing
    /// the caller to `--reset` when empty after normalization.
    pub(crate) fn from_cli(raw: &str, reset_hint: &str) -> Result<Self, String> {
        let normalized = normalize(raw);
        if normalized.is_empty() {
            return Err(format!("project name can't be empty; {reset_hint}"));
        }
        Ok(Self::Custom(normalized))
    }
}

/// The updated project after a rename or reset.
pub(crate) struct Renamed {
    pub(crate) project_id: String,
    pub(crate) name: String,
    pub(crate) renamed: Option<String>,
    pub(crate) root: String,
}

/// Normalizes a user-supplied custom project name: replaces whitespace control
/// characters (`\n`, `\r`, `\t`, etc.) with spaces, drops all other control
/// characters, collapses whitespace runs to a single space, and caps at
/// [`crate::command::RENAMED_MAX`] characters.
pub(crate) fn normalize(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter_map(|c| {
            if c.is_control() {
                c.is_whitespace().then_some(' ')
            } else {
                Some(c)
            }
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let capped: String = collapsed
        .chars()
        .take(crate::command::RENAMED_MAX)
        .collect();
    capped.trim_end().to_owned()
}

/// Applies `name` as the custom display name for `project` inside `tx`.
///
/// [`ProjectName::Reset`], or a custom name equal to the project's current
/// derived `projects.name`, clears `renamed` to `NULL`. Rejects unknown
/// projects as [`Rejection::NotFound`] and Home as [`Rejection::Unsupported`].
pub(crate) fn set_in_tx(
    tx: &Connection,
    project: &ProjectId,
    name: &ProjectName,
) -> Result<Result<Renamed, Rejection>, rusqlite::Error> {
    let found: Option<(String, String, String)> = tx
        .query_row(
            "SELECT kind, name, root FROM projects WHERE project_id = ?1",
            [&project.0],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((kind, derived, root)) = found else {
        return Ok(Err(Rejection::NotFound {}));
    };
    if crate::folder::kind_of(&kind) == ProjectKind::Home {
        return Ok(Err(Rejection::Unsupported {}));
    }
    let stored = match name {
        ProjectName::Reset => None,
        ProjectName::Custom(custom) if custom == &derived => None,
        ProjectName::Custom(custom) => Some(custom.clone()),
    };
    tx.execute(
        "UPDATE projects SET renamed = ?2 WHERE project_id = ?1",
        params![&project.0, stored.as_deref()],
    )?;
    Ok(Ok(Renamed {
        project_id: project.0.clone(),
        name: derived,
        renamed: stored,
        root,
    }))
}

/// Sets or clears (`name == None`) the custom display name of the registered
/// project containing `path`, and publishes the updated row.
pub(crate) fn rename_path(
    shared: &Shared,
    path: &Path,
    name: Option<&str>,
) -> Result<Renamed, String> {
    let target = match name {
        Some(raw) => ProjectName::from_cli(raw, "pass --reset to restore the default name")?,
        None => ProjectName::Reset,
    };
    let dir = crate::profile::canonical(path);
    if crate::folder::is_home(&dir) {
        return Err("Home can't be renamed".into());
    }
    let common = crate::profile::common_git_dir(&dir);
    let project_id = lookup_project(&shared.db(), &dir, common.as_deref())?.ok_or_else(|| {
        format!(
            "{} is in no project chasm knows; add it with chasm ctl project add",
            dir.display()
        )
    })?;
    let mut db = shared.db();
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let outcome = set_in_tx(&tx, &project_id, &target).map_err(|e| e.to_string())?;
    let renamed = match outcome {
        Ok(renamed) => renamed,
        Err(Rejection::Unsupported {}) => return Err("Home can't be renamed".into()),
        Err(Rejection::NotFound {}) => {
            return Err(format!("project {} is no longer registered", project_id.0));
        }
        Err(other) => return Err(format!("cannot rename project: {other:?}")),
    };
    tx.commit().map_err(|e| e.to_string())?;
    shared.publish(GlobalMsg::RereadProject(project_id));
    Ok(renamed)
}

/// Resolves `dir` to a registered non-Home project, giving an exact registered
/// folder project precedence (matching catalog registration) before checking
/// Git repository membership via `common`.
fn lookup_project(
    db: &Connection,
    dir: &Path,
    common: Option<&Path>,
) -> Result<Option<ProjectId>, String> {
    if let Some(id) = db
        .query_row(
            "SELECT project_id FROM projects WHERE kind = 'folder' AND root = ?1",
            [dir.to_string_lossy().as_ref()],
            |r| Ok(ProjectId(r.get(0)?)),
        )
        .optional()
        .map_err(|e| format!("cannot read the projects: {e}"))?
    {
        return Ok(Some(id));
    }
    if let Some(common) = common {
        return db
            .query_row(
                "SELECT project_id FROM projects WHERE common_git_dir = ?1",
                [common.to_string_lossy().as_ref()],
                |r| Ok(ProjectId(r.get(0)?)),
            )
            .optional()
            .map_err(|e| format!("cannot read the projects: {e}"));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_strips_controls_collapses_whitespace_and_caps_length() {
        assert_eq!(normalize("  app \n\t billing  "), "app billing");
        assert_eq!(normalize("foo\x00\x07bar"), "foobar");
        assert_eq!(normalize("   \n\r\t\x1b  "), "");
        assert_eq!(normalize("team:app / v2 🚀"), "team:app / v2 🚀");

        let long = format!("{} tail", "a".repeat(crate::command::RENAMED_MAX - 1));
        assert_eq!(
            normalize(&long),
            "a".repeat(crate::command::RENAMED_MAX - 1)
        );

        let exact = "b".repeat(crate::command::RENAMED_MAX + 25);
        assert_eq!(
            normalize(&exact).chars().count(),
            crate::command::RENAMED_MAX
        );
    }
}
