//! A worktree for a pull request: its head branch checked out as
//! `gh pr checkout` does, from a remote for the head repository, added as
//! `fork-<owner>` for a fork that has none, the local branch tracking and
//! pushing to the head branch. Its base is the pull request's base on the
//! remote of the base repository.
//!
//! A worktree that has the head branch already, tracked or, for a branch of
//! the base repository, by name and tracking nothing, is the pull
//! request's: it is opened rather than another made.
//!
//! A branch of the base repository keeps its name, or is named
//! `<owner>-<branch>` if a local branch of something else has it. A fork's
//! is named `pr-<number>-<branch>`, unless a local branch tracks it already:
//! that one is checked out under the name it has. Where the local name isn't
//! the head branch's, git's config for that branch alone has a plain
//! `git push` go to its upstream (`CreatePlan::configure`).

use std::path::PathBuf;
use std::time::Duration;

use chasm_catalog::github::{FORK_REMOTE, Hosts, Refs, Repo, fork_branch};
use chasm_catalog::pulls::PullHead;
use chasm_catalog::{Project, Tools};

use crate::create::{self, CreatePlan, Source, Step};
use crate::git;

/// How long reading the repository's refs may take.
const REFS_TIMEOUT: Duration = Duration::from_secs(30);

/// What checking out a pull request comes to.
#[derive(Debug)]
pub enum PrPlan {
    /// A worktree has its branch already; an agent for it starts in
    /// `working_dir`.
    Existing {
        path: PathBuf,
        working_dir: PathBuf,
        branch: String,
    },
    Create(Box<CreatePlan>),
}

/// The GitHub repository of the project's pull requests: `wanted` if a
/// remote fetches from it, else the one [`Refs::base`] names.
pub fn repo(
    tools: &Tools,
    hosts: &Hosts,
    project: &Project,
    wanted: Option<&Repo>,
) -> Result<Repo, String> {
    let refs = Refs::read(tools, hosts, &project.root, REFS_TIMEOUT)?;
    match wanted {
        Some(repo) if refs.remote_for(repo).is_some() => Ok(repo.clone()),
        Some(repo) => Err(format!("no remote of the project fetches from {repo}")),
        None => refs
            .base()
            .map(|(_, repo)| repo.clone())
            .ok_or_else(|| "the project has no GitHub remote".to_owned()),
    }
}

/// The project's refs, with the remote and GitHub repository its pull
/// requests are read from.
pub fn base(
    tools: &Tools,
    hosts: &Hosts,
    project: &Project,
) -> Result<(Refs, String, Repo), String> {
    let refs = Refs::read(tools, hosts, &project.root, REFS_TIMEOUT)?;
    let (remote, repo) = (refs.base()).ok_or("the project has no GitHub remote")?;
    let (remote, repo) = (remote.to_owned(), repo.clone());
    Ok((refs, remote, repo))
}

/// Resolves checking out `pull` in `project` without changing anything.
pub fn plan(
    tools: &Tools,
    hosts: &Hosts,
    project: &Project,
    pull: &PullHead,
) -> Result<PrPlan, String> {
    plan_with_config(
        tools,
        hosts,
        project,
        pull,
        create::config(tools, project, &project.root)?,
    )
}
pub fn plan_with_config(
    tools: &Tools,
    hosts: &Hosts,
    project: &Project,
    pull: &PullHead,
    config: crate::config::Config,
) -> Result<PrPlan, String> {
    let root = &project.root;
    let refs = Refs::read(tools, hosts, root, REFS_TIMEOUT)?;
    let number = pull.number;
    let base_remote = refs
        .remote_for(&pull.base)
        .ok_or_else(|| format!("no remote of the project fetches from {}", pull.base))?;
    let Some(head) = &pull.head else {
        return Err(format!(
            "#{number}'s branch is gone: its repository was deleted"
        ));
    };
    let fork = *head != pull.base;
    let head_ref = pull.head_ref.as_str();
    // A branch is the pull request's if it tracks its head branch or, in
    // the base repository, has its name and tracks nothing.
    let ours = |branch: &str| {
        refs.tracks(branch, head, head_ref)
            || (!fork && branch == head_ref && !refs.has_upstream(branch))
    };
    let worktrees = chasm_catalog::list_worktrees(tools, project).map_err(|e| e.to_string())?;
    // A worktree whose directory is gone isn't there to open.
    if let Some(w) = worktrees
        .iter()
        .find(|w| w.path.is_dir() && w.branch_name().is_some_and(&ours))
    {
        let rel = crate::config::scope(&w.path)?.unwrap_or_else(|| config.rel_dir.clone());
        let cwd = crate::config::checked(&w.path, &rel)?;
        return Ok(PrPlan::Existing {
            path: w.path.clone(),
            working_dir: Some(cwd)
                .filter(|d| d.is_dir())
                .unwrap_or_else(|| w.path.clone()),
            branch: w.branch_name().unwrap_or_default().to_owned(),
        });
    }
    if !pull.open {
        return Err(format!("#{number} isn't open"));
    }
    for (what, name) in [("branch", head_ref), ("base", pull.base_ref.as_str())] {
        let valid = !name.starts_with('-')
            && git::run(tools, root, ["check-ref-format", "--branch", name]).is_ok();
        if !valid {
            return Err(format!(
                "#{number}'s {what} {name:?} isn't a valid branch name"
            ));
        }
    }
    let (remote, url) = if fork {
        match refs.remote_for(head) {
            Some(remote) => (remote.to_owned(), None),
            None => {
                let name = [
                    format!("{FORK_REMOTE}{}", head.owner),
                    format!("{FORK_REMOTE}{}-{}", head.owner, head.name),
                ]
                .into_iter()
                .find(|n| refs.url(n).is_none())
                .ok_or_else(|| {
                    format!(
                        "remotes {FORK_REMOTE}{0} and {FORK_REMOTE}{0}-{1} name other repositories",
                        head.owner, head.name
                    )
                })?;
                let https = refs
                    .url(base_remote)
                    .is_some_and(|u| u.starts_with("https://") || u.starts_with("http://"));
                let url = if https {
                    format!("https://{}/{}/{}.git", head.host, head.owner, head.name)
                } else {
                    format!("git@{}:{}/{}.git", head.host, head.owner, head.name)
                };
                (name, Some(url))
            }
        }
    } else {
        (base_remote.to_owned(), None)
    };
    // Pushing goes to the head branch only through a remote that pushes
    // to its repository.
    let push_remote = (url.is_some() || refs.pushes_to(&remote, head)).then(|| remote.clone());
    // The first name that is free, or the pull request's branch already,
    // whose worktree directory is free too, each with its worktree's name.
    let aliased = if fork {
        fork_branch(number, head_ref)
    } else {
        format!("{}-{head_ref}", head.owner)
    };
    let mut names = vec![aliased.clone()];
    names.extend((2..10).map(|n| format!("{aliased}-{n}")));
    let mut candidates: Vec<(String, String)> = Vec::new();
    if fork {
        // The number stays in the worktree's name when a config names
        // worktrees by the last component of their branch.
        let handles: Vec<String> = names
            .iter()
            .map(|n| config.handle(&n.replace('/', "-")))
            .collect();
        // Any branch that tracks the head, unless a worktree whose
        // directory is gone still holds it.
        let mut tracking = refs.tracking(head, head_ref);
        tracking.retain(|b| !worktrees.iter().any(|w| w.branch_name() == Some(*b)));
        tracking.sort_by_key(|b| (!names.iter().any(|n| n == b), *b != head_ref));
        for branch in tracking {
            candidates.push((branch.to_owned(), config.handle(branch)));
            candidates.extend(handles.iter().map(|h| (branch.to_owned(), h.clone())));
        }
        candidates.extend(names.into_iter().zip(handles));
    } else {
        names.insert(0, head_ref.to_owned());
        candidates.extend(names.into_iter().map(|n| {
            let handle = config.handle(&n);
            (n, handle)
        }));
    }
    let worktree_base = create::resolved(
        &config
            .worktree_base(root, &tools.env)
            .map_err(|e| e.to_string())?,
    );
    let mut refused = None;
    let mut chosen = None;
    for (name, handle) in candidates {
        let existing = if !refs.branch_conflicts(&name) {
            false
        } else if refs.has_branch(&name) && ours(&name) {
            true
        } else {
            continue;
        };
        if handle.is_empty() {
            refused.get_or_insert(format!("{name:?} gives an empty worktree name"));
            continue;
        }
        let path = worktree_base.join(&handle);
        match create::check_free(&path, &worktrees) {
            Ok(()) => {
                chosen = Some((name, existing, handle, path));
                break;
            }
            Err(e) => {
                refused.get_or_insert(e);
            }
        }
    }
    let Some((branch, existing, handle, path)) = chosen else {
        return Err(
            refused.unwrap_or_else(|| format!("branches {aliased} and its variants are taken"))
        );
    };
    let source = Source::PullRequest {
        number,
        remote,
        url,
        push_remote,
        head_ref: head_ref.to_owned(),
        base_remote: base_remote.to_owned(),
        base_ref: pull.base_ref.clone(),
        existing,
    };
    let mut plan = create::build(project, &branch, handle, path, source, &config, true);
    plan.steps.insert(0, Step::Fetch { number });
    Ok(PrPlan::Create(Box::new(plan)))
}
