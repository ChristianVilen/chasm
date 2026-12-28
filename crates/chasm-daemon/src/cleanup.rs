//! Cleanup of worktrees: what holds one from being removed, the one
//! evaluator the sheets, the CLI and the removal itself use, and the
//! candidates cleanup lists, read by a light pass that hashes nothing and
//! scans no process.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use chasm_catalog::CatalogError;
use chasm_model::ActionId;
use chasm_protocol::{
    CleanupCandidate, CleanupReason, FetchBody, FetchError, Hold, LinkedFolder, MergeEvidence,
    ProjectId, WorktreeAgent, WorktreeAgentState, WorktreeRef, WorktreeSize, WorktreeTerminal,
};
use chasm_run::run_dir;

use crate::asks::limit;
use crate::worktree::LoadError;
use crate::{Shared, now_ms};

/// Activity this recent is a soft hold.
const RECENT: Duration = Duration::from_secs(60 * 60);
/// "Nothing beyond base" waits this long without activity.
const BEYOND_BASE_AFTER: Duration = Duration::from_secs(24 * 60 * 60);
/// How long reading a project's refs and evidence may take.
const EVIDENCE_TIMEOUT: Duration = Duration::from_secs(5);

/// What the evaluator reads of a worktree, from a full inspection or the
/// light pass.
pub(crate) struct Facts<'a> {
    pub head: bool,
    pub locked: Option<&'a str>,
    pub changed: usize,
    pub untracked: usize,
    pub conflicted: usize,
    /// Files with changes a rebase set aside and never put back.
    pub set_aside: usize,
    /// Ignored paths a snapshot doesn't keep, as git lists them.
    pub ignored: &'a [String],
    pub unpushed_count: u64,
    pub merge: Option<&'a MergeEvidence>,
    pub agents: &'a [WorktreeAgent],
    pub terminals: &'a [WorktreeTerminal],
    /// Processes chasm didn't start, and whether the scan was complete;
    /// none from the light pass, which scans none.
    pub processes: Option<(usize, bool)>,
    /// Every live terminal run's processes could be read.
    pub members_complete: bool,
    /// A worktree operation, rewind or undo holds it.
    pub operation: bool,
    pub last_activity_ms: Option<i64>,
}

/// What holds the worktree of `facts`, hard ones first; ignored paths
/// whose name is in `disposable` don't.
pub(crate) fn holds(facts: &Facts, disposable: &[String], now_ms: i64) -> Vec<Hold> {
    let mut holds = Vec::new();
    if let Some(reason) = facts.locked {
        holds.push(Hold::Locked {
            reason: reason.to_owned(),
        });
    }
    if facts.operation {
        holds.push(Hold::Operation {});
    }
    if !facts.head {
        holds.push(Hold::NoCommit {});
    }
    if facts.conflicted > 0 {
        holds.push(Hold::Conflicts {
            count: facts.conflicted as u32,
        });
    }
    if facts.changed + facts.untracked > 0 {
        holds.push(Hold::Changes {
            changed: facts.changed as u32,
            untracked: facts.untracked as u32,
        });
    }
    if facts.set_aside > 0 {
        holds.push(Hold::SetAside {
            files: facts.set_aside as u32,
        });
    }
    if facts.unpushed_count > 0 && !facts.merge.is_some_and(MergeEvidence::published) {
        holds.push(Hold::Unpushed {
            count: facts.unpushed_count,
        });
    }
    let busy = (facts.agents.iter())
        .filter(|a| !matches!(a.state, WorktreeAgentState::Idle {}) || !a.tasks.is_empty())
        .count();
    if busy > 0 {
        holds.push(Hold::AgentBusy {
            agents: busy as u32,
        });
    }
    let queued: u32 = facts.agents.iter().map(|a| a.queued).sum();
    if queued > 0 {
        holds.push(Hold::Queued { prompts: queued });
    }
    let mut commands: Vec<String> = Vec::new();
    for running in facts.terminals.iter().flat_map(|t| &t.running) {
        if !commands.contains(running) {
            commands.push(running.clone());
        }
    }
    if !commands.is_empty() {
        holds.push(Hold::TerminalRunning { commands });
    }
    if let Some((count, complete)) = facts.processes {
        if count > 0 {
            holds.push(Hold::Processes {
                count: count as u32,
            });
        }
        if !complete {
            holds.push(Hold::ScanIncomplete {});
        }
    }
    let scanned = facts.processes.is_none_or(|(_, complete)| complete);
    if !facts.members_complete && scanned {
        holds.push(Hold::ScanIncomplete {});
    }
    let kept: Vec<String> = (facts.ignored.iter())
        .filter(|p| !is_disposable(p, disposable))
        .cloned()
        .collect();
    if !kept.is_empty() {
        holds.push(Hold::IgnoredFiles { paths: kept });
    }
    if let Some(at_ms) = facts.last_activity_ms
        && now_ms - at_ms < RECENT.as_millis() as i64
    {
        holds.push(Hold::RecentActivity { at_ms });
    }
    let unseen = facts.agents.iter().filter(|a| a.unseen).count();
    if unseen > 0 {
        holds.push(Hold::Unseen {
            agents: unseen as u32,
        });
    }
    holds
}

/// Whether the ignored `entry` (a directory ends in `/`) is named as
/// disposable, wherever it is: `crates/app/target/` is as `target/`.
pub(crate) fn is_disposable(entry: &str, disposable: &[String]) -> bool {
    Path::new(entry.trim_end_matches('/'))
        .file_name()
        .is_some_and(|name| disposable.iter().any(|d| name == d.as_str()))
}

/// When anything last happened in the worktree at `path`: its agents' and
/// terminals' output and input, git's index and HEAD there, the
/// checkout's top directory, and `committed_ms`, its HEAD's commit time.
/// None if nothing tells.
pub(crate) fn activity(shared: &Shared, path: &Path, committed_ms: Option<i64>) -> Option<i64> {
    let mut latest = committed_ms;
    let mut see = |ms: Option<i64>| {
        if let Some(ms) = ms {
            latest = Some(latest.map_or(ms, |l| l.max(ms)));
        }
    };
    let within = |dir: &str| Path::new(dir).starts_with(path);
    let rows = shared.with_db(|db| {
        let sessions: Vec<(String, String, Option<String>, i64)> = db
            .prepare_cached("SELECT session_id, cwd, current_run, created_at FROM sessions")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let terminals: Vec<(String, i64, Option<i64>)> = db
            .prepare_cached(
                "SELECT t.worktree, t.created_at, MAX(r.last_activity_at) FROM terminals t \
                 LEFT JOIN terminal_runs r ON r.terminal_id = t.terminal_id \
                 GROUP BY t.terminal_id",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok::<_, rusqlite::Error>((sessions, terminals))
    });
    match rows {
        Ok((sessions, terminals)) => {
            for (session, _, run, created) in sessions.into_iter().filter(|s| within(&s.1)) {
                see(Some(created));
                if let Some(run) = run {
                    let dir = run_dir(&shared.paths, &session, &run);
                    // Its output, input, and its end.
                    for name in [
                        chasm_run::session_dir::OUT,
                        chasm_run::session_dir::OUT_PACKED,
                        chasm_run::session_dir::IN_LOG,
                        chasm_run::session_dir::EXIT,
                    ] {
                        see(mtime_ms(&dir.join(name)));
                    }
                }
            }
            for (_, created, active) in terminals.into_iter().filter(|t| within(&t.0)) {
                see(Some(created));
                see(active);
            }
        }
        Err(e) => eprintln!("chasmd: cannot read activity in {}: {e}", path.display()),
    }
    if let Some(git_dir) = git_dir(path) {
        for name in ["index", "HEAD", "logs/HEAD"] {
            see(mtime_ms(&git_dir.join(name)));
        }
    }
    see(mtime_ms(path));
    latest
}

/// The git directory of the worktree at `path`, as its `.git` names it.
fn git_dir(path: &Path) -> Option<PathBuf> {
    let dot_git = path.join(".git");
    let meta = std::fs::symlink_metadata(&dot_git).ok()?;
    if meta.is_dir() {
        return Some(dot_git);
    }
    let text = std::fs::read_to_string(&dot_git).ok()?;
    let dir = text.lines().next()?.strip_prefix("gitdir:")?.trim();
    Some(path.join(dir))
}

fn mtime_ms(path: &Path) -> Option<i64> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    Some(modified.duration_since(UNIX_EPOCH).ok()?.as_millis() as i64)
}

/// Whether a worktree operation other than `except`, a setup holding a
/// session, or a rewind or undo holds the worktree at `path`.
pub(crate) fn operation(shared: &Shared, path: &Path, except: Option<ActionId>) -> bool {
    shared
        .with_db(|db| crate::worktree::op_holds(&shared.worktree_ops, db, path, except))
        .unwrap_or_else(|e| {
            eprintln!("chasmd: cannot read operations on {}: {e}", path.display());
            // Unknown holds: nothing is removed on a guess.
            true
        })
}

/// Why cleanup lists a worktree with `merge` evidence, whose upstream is
/// gone if `upstream_gone`, last active at `activity`.
fn reasons(
    merge: Option<&MergeEvidence>,
    upstream_gone: bool,
    activity: Option<i64>,
    idle_after: Duration,
    now_ms: i64,
) -> Vec<CleanupReason> {
    let quiet_for = |d: Duration| activity.is_some_and(|at| now_ms - at >= d.as_millis() as i64);
    let mut reasons = Vec::new();
    if merge.is_some_and(MergeEvidence::merged_at_head) {
        reasons.push(CleanupReason::PrMerged);
    }
    if merge.is_some_and(|m| m.in_base == Some(true)) && quiet_for(BEYOND_BASE_AFTER) {
        reasons.push(CleanupReason::NothingBeyondBase);
    }
    if merge.is_some_and(MergeEvidence::pr_closed) {
        reasons.push(CleanupReason::PrClosed);
    }
    if upstream_gone && merge.is_none_or(|m| m.pr.is_none()) {
        reasons.push(CleanupReason::RemoteGone);
    }
    if quiet_for(idle_after) {
        reasons.push(CleanupReason::Idle);
    }
    reasons
}

/// Answers `CleanupCandidates`: the worktrees of `project`, else of every
/// project of the active profile, but main and locked ones; the lock of a checkout that never
/// finished, which removal takes off, doesn't count. A project that can't
/// be read is listed as failed, in words for the user; the others still
/// answer. Asked for every project, one whose folder isn't there has
/// nothing to clean up and isn't a failure.
pub(crate) fn candidates(shared: &Shared, project: Option<&ProjectId>) -> FetchBody {
    let ids: Vec<ProjectId> = match project {
        Some(id) => vec![id.clone()],
        None => shared
            .with_db(|db| {
                let active = crate::profile::active(db, &shared.settings.config())?;
                shown_projects(db, &active)
            })
            .unwrap_or_else(|e| {
                eprintln!("chasmd: cannot list projects: {e}");
                Vec::new()
            }),
    };
    let mut rows = Vec::new();
    let mut failed = Vec::new();
    for (id, catalog) in catalogs(shared, ids) {
        match catalog.and_then(|c| project_candidates(shared, &id, c)) {
            Ok(found) => rows.extend(found),
            Err(Unread::NoFolder(_)) if project.is_none() => {}
            Err(e) => failed.push((id, e.to_string())),
        }
    }
    FetchBody::CleanupCandidates { rows, failed }
}

/// The projects the app shows under profile `active`: its own and those
/// still to be placed in a profile, as the sidebar lists them.
fn shown_projects(db: &rusqlite::Connection, active: &str) -> rusqlite::Result<Vec<ProjectId>> {
    db.prepare(
        // A folder project has no worktrees to clean up.
        "SELECT project_id FROM projects \
         WHERE kind = 'git' AND (profile_id IS NULL OR profile_id = ?1) ORDER BY name",
    )?
    .query_map([active], |r| r.get::<_, String>(0).map(ProjectId))?
    .collect()
}

/// Why a project's worktrees can't be listed; displayed, for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Unread {
    /// Its folder isn't there: deleted, moved, or on a disk that isn't
    /// mounted.
    NoFolder(PathBuf),
    Other(String),
}

impl std::fmt::Display for Unread {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Unread::NoFolder(root) => write!(
                f,
                "the project's folder {} is missing; it was moved or deleted, or its disk isn't connected",
                crate::profile::tilde(root)
            ),
            Unread::Other(why) => f.write_str(why),
        }
    }
}

impl Unread {
    /// Why reading the project at `root` failed with `error`.
    fn new(root: &Path, error: LoadError) -> Self {
        let missing = |path: &Path| {
            std::fs::metadata(path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        };
        if missing(root) {
            return Unread::NoFolder(root.to_owned());
        }
        let folder = crate::profile::tilde(root);
        Unread::Other(match error {
            LoadError::Other(why) => why,
            LoadError::Catalog(e) => match e {
                CatalogError::NotARepository { .. } => {
                    format!("the project's folder {folder} isn't a git repository any more")
                }
                CatalogError::Io { source, .. }
                    if source.kind() == std::io::ErrorKind::PermissionDenied =>
                {
                    format!("chasm isn't allowed to read the project's folder {folder}")
                }
                CatalogError::TimedOut { .. } => too_slow(root),
                CatalogError::Git { stderr, .. } if !stderr.is_empty() => {
                    format!("git can't read {folder}: {stderr}")
                }
                e => format!("{folder} can't be read: {e}"),
            },
        })
    }
}

/// The catalogs of projects `ids`, read at once. One that doesn't answer
/// in time is unread.
fn catalogs(
    shared: &Shared,
    ids: Vec<ProjectId>,
) -> Vec<(ProjectId, Result<chasm_catalog::Catalog, Unread>)> {
    let until = Instant::now() + limit();
    let asks = &shared.listing.catalogs;
    let asked: Vec<_> = (ids.into_iter())
        .map(|id| {
            let asked = match crate::worktree::repository(shared, &id) {
                Ok(Some(repository)) => {
                    let root = repository.root.clone();
                    let asked = asks.begin(id.clone(), until, move |deadline| {
                        (repository.load(Some(deadline)))
                            .map_err(|e| Unread::new(&repository.root, e))
                    });
                    Ok((root, asked))
                }
                Ok(None) => Err(Unread::Other(
                    "chasm doesn't have this project any more".into(),
                )),
                Err(LoadError::Other(why)) => Err(Unread::Other(why)),
                Err(LoadError::Catalog(e)) => Err(Unread::Other(e.to_string())),
            };
            (id, asked)
        })
        .collect();
    (asked.into_iter())
        .map(|(id, asked)| {
            let catalog = asked.and_then(|(root, asked)| {
                asks.wait(asked)
                    .unwrap_or_else(|| Err(Unread::Other(too_slow(&root))))
            });
            (id, catalog)
        })
        .collect()
}

fn too_slow(root: &Path) -> String {
    format!("git took too long to read {}", crate::profile::tilde(root))
}

fn project_candidates(
    shared: &Shared,
    id: &ProjectId,
    catalog: chasm_catalog::Catalog,
) -> Result<Vec<CleanupCandidate>, Unread> {
    let root = catalog.project.root.clone();
    read_candidates(shared, id, catalog).map_err(|e| Unread::new(&root, e))
}

fn read_candidates(
    shared: &Shared,
    id: &ProjectId,
    catalog: chasm_catalog::Catalog,
) -> Result<Vec<CleanupCandidate>, LoadError> {
    let project = catalog.project;
    let tools = crate::worktree::tools(shared)?;
    let config = shared.settings.config();
    let now = now_ms();
    let refs = chasm_catalog::github::Refs::read(
        &tools,
        shared.settings.hosts(),
        &project.root,
        EVIDENCE_TIMEOUT,
    )
    .ok();
    let branches = chasm_worktree::inspect::branches(&tools, &project.root)?;
    let mut rows = Vec::new();
    for w in catalog.worktrees {
        if w.path == project.root || w.bare || w.prunable.is_some() {
            continue;
        }
        if w.locked.as_deref().is_some_and(|l| l != "initializing") {
            continue;
        }
        let branch = w.branch_name().map(str::to_owned);
        let head = w.head.clone().filter(|h| h.bytes().any(|b| b != b'0'));
        let tip = branch.as_ref().and_then(|b| branches.get(b));
        let committed = match (tip, &head) {
            (Some(tip), _) => Some(tip.committed_ms),
            (None, Some(_)) => chasm_worktree::inspect::head_committed_ms(&tools, &w.path),
            (None, None) => None,
        };
        let deadline = Instant::now() + EVIDENCE_TIMEOUT;
        let merge = match (&branch, &head) {
            (Some(branch), Some(head)) => crate::removal::evidence(
                shared,
                &tools,
                refs.as_ref(),
                crate::removal::Checkout {
                    project: id,
                    path: &w.path,
                    branch,
                    head,
                },
                deadline,
            ),
            _ => None,
        };
        let last_activity_ms = activity(shared, &w.path, committed);
        let reasons = reasons(
            merge.as_ref(),
            tip.is_some_and(|t| t.upstream_gone),
            last_activity_ms,
            config.worktree.cleanup_idle_after,
            now,
        );
        let mut row = CleanupCandidate {
            worktree: WorktreeRef {
                project: id.clone(),
                path: w.path.to_string_lossy().into_owned(),
            },
            branch,
            reasons,
            merge,
            last_activity_ms,
            unpushed_count: 0,
            agents: 0,
            terminals: 0,
            holds: None,
        };
        let locked = w.locked.as_deref();
        if !row.reasons.is_empty() || locked.is_some() {
            light(
                shared,
                &tools,
                &w.path,
                head.is_some(),
                locked,
                &mut row,
                now,
            )
            .unwrap_or_else(|e| eprintln!("chasmd: cannot check {}: {e}", w.path.display()));
        }
        rows.push(row);
    }
    Ok(rows)
}

/// Fills in `row`'s holds by the light pass, and what removing it stops.
fn light(
    shared: &Shared,
    tools: &chasm_catalog::Tools,
    path: &Path,
    head: bool,
    locked: Option<&str>,
    row: &mut CleanupCandidate,
    now: i64,
) -> Result<(), String> {
    let published = row.merge.as_ref().is_some_and(MergeEvidence::published);
    let found = chasm_worktree::inspect::light(
        tools,
        path,
        row.branch.as_deref(),
        locked,
        head && !published,
    )?;
    let chasm = crate::removal::chasm_in(shared, path, None)?;
    let config = shared.settings.config();
    let facts = Facts {
        head,
        locked: locked.filter(|_| !found.unlocks(locked)),
        changed: found.changed.len() + found.local_submodules.len(),
        untracked: found.untracked.len(),
        conflicted: found.conflicted.len(),
        set_aside: crate::worktree::files_set_aside(shared, tools, path)?.len(),
        ignored: &found.ignored,
        unpushed_count: found.unpushed_count,
        merge: row.merge.as_ref(),
        agents: &chasm.agents,
        terminals: &chasm.terminals,
        processes: None,
        members_complete: chasm.members_complete,
        operation: operation(shared, path, None),
        last_activity_ms: row.last_activity_ms,
    };
    row.holds = Some(holds(&facts, &config.worktree.cleanup_disposable, now));
    row.unpushed_count = found.unpushed_count;
    // Those a removal archives.
    row.agents = chasm.agents.iter().filter(|a| !a.keeps_chat).count() as u32;
    row.terminals = chasm.terminals.len() as u32;
    Ok(())
}

/// How long a measured size is answered again without a walk.
const SIZE_KEPT: Duration = Duration::from_secs(5 * 60);

/// Checkout sizes measured lately.
#[derive(Default)]
pub(crate) struct Sizes {
    /// By project and checkout: the project's root, and when.
    kept: HashMap<(ProjectId, PathBuf), (PathBuf, Instant, WorktreeSize)>,
    /// Bumped as a project's worktrees are read again, by its root: a
    /// walk that saw an older one isn't kept.
    generations: HashMap<PathBuf, u64>,
}

/// Forgets the sizes of the worktrees of the project at `root`, which
/// changed or may have.
pub(crate) fn forget_sizes(shared: &Shared, root: &Path) {
    let mut sizes = shared.sizes.lock().unwrap();
    sizes.kept.retain(|_, (r, _, _)| r != root);
    *sizes.generations.entry(root.to_path_buf()).or_default() += 1;
}

/// What `worktree`'s checkout takes on disk, measured unless measured in
/// the last five minutes and not `fresh`. Only a checkout git lists is
/// measured, never the repository's own directory.
pub(crate) fn size(
    shared: &Shared,
    worktree: &WorktreeRef,
    fresh: bool,
) -> Result<WorktreeSize, FetchError> {
    let internal = |message: String| FetchError::Internal { message };
    let key = (worktree.project.clone(), PathBuf::from(&worktree.path));
    if !fresh {
        let mut sizes = shared.sizes.lock().unwrap();
        sizes.kept.retain(|_, (_, at, _)| at.elapsed() < SIZE_KEPT);
        let kept = sizes.kept.get(&key).map(|(_, _, size)| size.clone());
        drop(sizes);
        // One measured as an operation ended may be of a checkout gone.
        if let Some(size) = kept.filter(|_| key.1.is_dir()) {
            return Ok(size);
        }
    }
    let project = crate::worktree::project_of(shared, &worktree.project)
        .map_err(internal)?
        .ok_or(FetchError::NotFound {})?;
    let generation = |shared: &Shared| {
        let sizes = shared.sizes.lock().unwrap();
        sizes.generations.get(&project.root).copied().unwrap_or(0)
    };
    let before = generation(shared);
    let tools = crate::worktree::tools(shared).map_err(internal)?;
    let listed =
        chasm_catalog::list_worktrees(&tools, &project).map_err(|e| internal(e.to_string()))?;
    let checkout = |w: &chasm_catalog::Worktree| w.path == key.1 && !w.bare && w.prunable.is_none();
    if !listed.iter().any(checkout) {
        return Err(FetchError::NotFound {});
    }
    let measured = chasm_worktree::size::measure(
        &key.1,
        &project.git_dir,
        chasm_worktree::size::Budget::DEFAULT,
    )
    .map_err(internal)?;
    let size = WorktreeSize {
        bytes: measured.checkout.bytes,
        partial: measured.checkout.partial,
        linked: measured
            .linked
            .into_iter()
            .map(|l| LinkedFolder {
                links: l.links.iter().map(|p| p.display().to_string()).collect(),
                target: l.target.display().to_string(),
                bytes: l.size.bytes,
                partial: l.size.partial,
            })
            .collect(),
    };
    let mut sizes = shared.sizes.lock().unwrap();
    if sizes.generations.get(&project.root).copied().unwrap_or(0) == before {
        sizes
            .kept
            .insert(key, (project.root, Instant::now(), size.clone()));
    }
    Ok(size)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> Facts<'static> {
        Facts {
            head: true,
            locked: None,
            changed: 0,
            untracked: 0,
            conflicted: 0,
            set_aside: 0,
            ignored: &[],
            unpushed_count: 0,
            merge: None,
            agents: &[],
            terminals: &[],
            processes: Some((0, true)),
            members_complete: true,
            operation: false,
            last_activity_ms: None,
        }
    }

    #[test]
    fn only_the_active_profiles_projects_are_listed() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::open(&dir.path().join("test.sqlite")).unwrap();
        for (id, name, profile) in [
            ("p-acme", "acme", Some("work")),
            ("p-notes", "notes", Some("personal")),
            ("p-new", "new", None),
            ("p-zed", "zed", Some("personal")),
        ] {
            db.execute(
                "INSERT INTO projects (project_id, common_git_dir, root, name, created_at, \
                 profile_id) VALUES (?1, ?2, ?2, ?3, 0, ?4)",
                rusqlite::params![id, format!("/src/{name}/.git"), name, profile],
            )
            .unwrap();
        }
        let ids = |active| -> Vec<String> {
            shown_projects(&db, active)
                .unwrap()
                .into_iter()
                .map(|p| p.0)
                .collect()
        };
        assert_eq!(ids("work"), ["p-acme", "p-new"]);
        assert_eq!(ids("personal"), ["p-new", "p-notes", "p-zed"]);
    }

    #[test]
    fn a_project_that_cant_be_read_says_why_in_words() {
        let dir = tempfile::tempdir().unwrap();
        let why = |root: &Path, e| Unread::new(root, LoadError::Catalog(e)).to_string();
        let not_found = || CatalogError::Io {
            context: "resolve x".into(),
            source: std::io::ErrorKind::NotFound.into(),
        };
        let gone = dir.path().join("gone");
        assert_eq!(
            Unread::new(&gone, LoadError::Catalog(not_found())),
            Unread::NoFolder(gone.clone())
        );
        let root = dir.path().display();
        assert_eq!(
            why(
                dir.path(),
                CatalogError::NotARepository {
                    path: dir.path().into(),
                    stderr: "fatal: not a git repository".into(),
                }
            ),
            format!("the project's folder {root} isn't a git repository any more")
        );
        assert_eq!(
            why(
                dir.path(),
                CatalogError::Io {
                    context: "resolve x".into(),
                    source: std::io::ErrorKind::PermissionDenied.into(),
                }
            ),
            format!("chasm isn't allowed to read the project's folder {root}")
        );
        // Something else that isn't found leaves the folder there.
        assert!(matches!(
            Unread::new(dir.path(), LoadError::Catalog(not_found())),
            Unread::Other(_)
        ));
    }

    #[test]
    fn disposable_ignored_paths_hold_nowhere_in_the_tree() {
        let disposable = vec!["target".to_owned(), ".DS_Store".to_owned()];
        let ignored = vec![
            "target/".to_owned(),
            "crates/app/target/".to_owned(),
            "docs/.DS_Store".to_owned(),
            ".env".to_owned(),
        ];
        let f = Facts {
            ignored: &ignored,
            ..facts()
        };
        assert_eq!(
            holds(&f, &disposable, 0),
            [Hold::IgnoredFiles {
                paths: vec![".env".to_owned()]
            }]
        );
    }

    #[test]
    fn changes_still_set_aside_hold() {
        let f = Facts {
            set_aside: 2,
            ..facts()
        };
        let found = holds(&f, &[], 0);
        assert_eq!(found, [Hold::SetAside { files: 2 }]);
        assert!(found[0].is_hard());
        assert_eq!(found[0].label(), "2 files set aside by a rebase");
    }

    #[test]
    fn unpushed_commits_hold_without_evidence_only() {
        let f = Facts {
            unpushed_count: 3,
            ..facts()
        };
        assert_eq!(holds(&f, &[], 0), [Hold::Unpushed { count: 3 }]);
        let merge = MergeEvidence {
            pr: None,
            pr_head: None,
            base_ref: Some("origin/main".into()),
            in_base: Some(true),
        };
        let f = Facts {
            unpushed_count: 3,
            merge: Some(&merge),
            ..facts()
        };
        assert!(holds(&f, &[], 0).is_empty());
    }

    #[test]
    fn an_incomplete_scan_and_recent_activity_hold() {
        let f = Facts {
            processes: Some((2, false)),
            last_activity_ms: Some(1_000),
            ..facts()
        };
        let found = holds(&f, &[], 1_000 + 60_000);
        assert_eq!(
            found,
            [
                Hold::Processes { count: 2 },
                Hold::ScanIncomplete {},
                Hold::RecentActivity { at_ms: 1_000 },
            ]
        );
        assert!(found[0].is_hard() && found[1].is_hard() && !found[2].is_hard());
    }

    #[test]
    fn reasons_need_known_quiet() {
        let day = 24 * 60 * 60 * 1000;
        let idle = Duration::from_secs(14 * 24 * 60 * 60);
        let in_base = MergeEvidence {
            pr: None,
            pr_head: None,
            base_ref: Some("origin/main".into()),
            in_base: Some(true),
        };
        assert!(reasons(Some(&in_base), false, None, idle, 100 * day).is_empty());
        assert_eq!(
            reasons(Some(&in_base), true, Some(0), idle, 2 * day),
            [CleanupReason::NothingBeyondBase, CleanupReason::RemoteGone]
        );
        assert_eq!(
            reasons(None, false, Some(0), idle, 15 * day),
            [CleanupReason::Idle]
        );
    }
}
