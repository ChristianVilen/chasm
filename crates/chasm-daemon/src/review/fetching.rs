//! Commits that review threads are on and the repository here lacks, as when
//! someone else pushed: fetched by their ids, in the background, so that the
//! threads can be placed. Each is tried once, until the user asks for the
//! review again. A shallow clone is left alone.

use std::collections::HashMap;
use std::path::Path;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chasm_catalog::github::{Refs, Repo};
use chasm_catalog::placing;
use chasm_protocol::{ProjectId, PullRef};
use chasm_worktree::fetch;

use super::Msg;
use crate::Shared;

/// How long the remote may take. No thread waits for it to show.
const TIMEOUT: Duration = Duration::from_secs(120);
/// How long reading the repository's remotes may take.
const REFS_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fetch {
    Running,
    /// It is over, and the repository still lacks the commit.
    Failed,
}

/// The fetches by repository, a project's, and commit.
#[derive(Clone, Default)]
pub(crate) struct Fetches(Arc<Mutex<HashMap<(ProjectId, String), Fetch>>>);

impl Fetches {
    fn with<T>(&self, f: impl FnOnce(&mut HashMap<(ProjectId, String), Fetch>) -> T) -> T {
        f(&mut self.0.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Commits of `project` that couldn't be fetched may be tried again;
    /// true if there are any.
    pub fn retry(&self, project: &ProjectId) -> bool {
        self.with(|all| {
            let before = all.len();
            all.retain(|(of, _), fetch| of != project || *fetch == Fetch::Running);
            all.len() < before
        })
    }

    /// Has those of `commits` of `pull` fetched that weren't tried, which
    /// the repository of the worktree at `dir` lacks. Returns those being
    /// fetched; `done` is told when that is over.
    pub fn want(
        &self,
        shared: &Shared,
        (project, dir): (&ProjectId, &Path),
        pull: &PullRef,
        commits: Vec<String>,
        done: &Sender<Msg>,
    ) -> Vec<String> {
        let key = |commit: &String| (project.clone(), commit.clone());
        let running = || {
            let is =
                |commit: &&String| self.with(|all| all.get(&key(commit)) == Some(&Fetch::Running));
            commits.iter().filter(is).cloned().collect()
        };
        if self.with(|all| commits.iter().all(|c| all.contains_key(&key(c)))) {
            return running();
        }
        let tools = match crate::ci::tools(shared, project) {
            Ok(tools) => tools,
            Err(e) => {
                eprintln!("chasmd: a pull request's commits can't be fetched: {e}");
                return running();
            }
        };
        if fetch::is_shallow(&tools, dir).unwrap_or(true) {
            return running();
        }
        // Another request can have started some meanwhile.
        let mut new = Vec::new();
        self.with(|all| {
            for commit in &commits {
                all.entry(key(commit)).or_insert_with(|| {
                    new.push(commit.clone());
                    Fetch::Running
                });
            }
        });
        if new.is_empty() {
            return running();
        }
        let hosts = shared.settings.hosts().clone();
        let (fetches, done) = (self.clone(), done.clone());
        let (project, dir) = (project.clone(), dir.to_owned());
        let repo = Repo::on(&pull.host, &pull.owner, &pull.name);
        thread::spawn(move || {
            let fetched = Refs::read(&tools, &hosts, &dir, REFS_TIMEOUT).and_then(|refs| {
                // GitHub has the commits of a repository's forks in it, and
                // its own in them.
                let remote = (refs.remote_for(&repo))
                    .or_else(|| refs.base().map(|(name, _)| name))
                    .ok_or("no remote is on GitHub")?;
                let deadline = Instant::now() + TIMEOUT;
                let fetch = |commits: &[String]| {
                    fetch::commits(&tools, &dir, remote, commits, deadline).map_err(|e| e.message)
                };
                let all = fetch(&new);
                if all.is_err() && new.len() > 1 {
                    // One the remote doesn't give fails the others with it.
                    for commit in &new {
                        let _ = fetch(std::slice::from_ref(commit));
                    }
                }
                all
            });
            if let Err(e) = fetched {
                eprintln!("chasmd: a pull request's commits weren't fetched: {e}");
            }
            let deadline = Instant::now() + REFS_TIMEOUT;
            let there: Vec<bool> = (new.iter())
                .map(|commit| placing::has(&tools, &dir, commit, deadline))
                .collect();
            fetches.with(|all| {
                for (commit, there) in new.into_iter().zip(there) {
                    let key = (project.clone(), commit);
                    match there {
                        // Pruned, it is fetched again.
                        true => all.remove(&key),
                        false => all.insert(key, Fetch::Failed),
                    };
                }
            });
            let _ = done.send(Msg::Fetched(project));
        });
        running()
    }
}
