//! Pull requests of worktree branches, read from GitHub with `gh`.
//!
//! A branch's pull request is looked up by the branch it pushes to: the
//! remote branch of its push or upstream ref, unless that is the remote's
//! default branch, else the branch of the same name on `origin`, or on the
//! only GitHub remote. A remote's default branch is the one its `HEAD` ref
//! names, or `main` or `master` when git has no such ref. A pull request
//! counts only if it comes from the repository the remote pushes to, so a
//! fork's branch of the same name never matches. It may target that
//! repository, the one the remote fetches from, `origin`'s or `upstream`'s.
//!
//! GitHub is github.com and every GitHub Enterprise host learned so far:
//! those `gh` uses in the environment of the [`Tools`] a repository's
//! remotes were read with ([`Hosts::learn_tools`]), and those chasm was told
//! of ([`Hosts::learn`]). A [`Hosts`] is held by whoever reads remotes, not
//! shared by the process.
//!
//! One `gh api graphql` request reads the pull requests of many branches
//! on one host. It only reads: nothing here writes to GitHub.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use serde::Deserialize;
mod follow;
pub mod threads;
mod watch;
pub use follow::*;
pub use watch::*;

use crate::Tools;
use crate::proc::Run;

/// gh's answer for a batch is a few kilobytes per branch, its checks'
/// names and links most of it.
const STDOUT_CAP: usize = 16 * 1024 * 1024;
/// The failure of a `gh` that printed more.
const INCOMPLETE: &str = "gh's output is incomplete";
/// Pull requests read per branch and repository; a branch name reused
/// across forks may have several.
const PER_BRANCH: usize = 10;
/// Checks read per pull request; counts and names are of these.
const CHECKS_READ: usize = 50;
/// Failing and running checks kept by name per pull request.
const CHECKS_KEPT: usize = 8;
/// Reviews and review requests read per pull request.
const REVIEWERS_READ: usize = 10;
/// gh's exit status when it has no credentials.
const GH_NO_AUTH: i32 = 4;

/// github.com's host name.
pub const GITHUB_COM: &str = "github.com";

/// A GitHub repository, lowercased: GitHub names are case-insensitive.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, Deserialize)]
pub struct Repo {
    /// github.com or a GitHub Enterprise host.
    pub host: String,
    pub owner: String,
    pub name: String,
}

/// `owner/name`, after the host unless it is github.com.
impl fmt::Display for Repo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.host != GITHUB_COM {
            write!(f, "{}/", self.host)?;
        }
        write!(f, "{}/{}", self.owner, self.name)
    }
}

/// The GitHub Enterprise hosts learned so far. Clones share one set, so
/// whoever holds a handle learns for all of them; separate sets know
/// nothing of each other.
#[derive(Clone, Debug, Default)]
pub struct Hosts(Arc<RwLock<BTreeSet<String>>>);

impl Hosts {
    /// Takes the hosts `gh` with configuration directory `dir` is signed
    /// in to as GitHub Enterprise hosts from now on.
    pub fn learn_config(&self, dir: &Path) {
        if let Ok(text) = std::fs::read_to_string(dir.join("hosts.yml")) {
            for host in config_hosts(&text) {
                self.learn(&host);
            }
        }
    }

    /// Takes the hosts `gh` run with `tools` uses as GitHub Enterprise
    /// hosts from now on: its `GH_HOST` and those it is signed in to.
    pub fn learn_tools(&self, tools: &Tools) {
        let set = |key: &str| {
            (tools.env.iter().rev())
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.clone())
                .filter(|v| !v.is_empty())
        };
        if let Some(host) = set("GH_HOST") {
            self.learn(&host.to_string_lossy());
        }
        let dir = (set("GH_CONFIG_DIR").map(PathBuf::from))
            .or_else(|| set("XDG_CONFIG_HOME").map(|d| PathBuf::from(d).join("gh")))
            .or_else(|| set("HOME").map(|h| PathBuf::from(h).join(".config/gh")));
        if let Some(dir) = dir {
            self.learn_config(&dir);
        }
    }

    /// Whether `host` is GitHub's: github.com or a known Enterprise host.
    pub fn is_github(&self, host: &str) -> bool {
        host.eq_ignore_ascii_case(GITHUB_COM)
            || self
                .0
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&host.to_ascii_lowercase())
    }

    /// Takes `host` as a GitHub Enterprise host from now on, as the agent
    /// published a pull request there. Whether it is new.
    pub fn learn(&self, host: &str) -> bool {
        let host = host.trim().to_ascii_lowercase();
        if host.is_empty() || host == GITHUB_COM {
            return false;
        }
        self.0
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(host)
    }
}

/// The hosts of `gh`'s `hosts.yml`: its top-level keys.
fn config_hosts(text: &str) -> impl Iterator<Item = String> + '_ {
    text.lines()
        .filter(|l| !l.starts_with([' ', '\t', '#', '-']))
        .filter_map(|l| l.trim_end().strip_suffix(':'))
        .map(|h| h.trim_matches(['"', '\'']).to_ascii_lowercase())
}

impl Repo {
    /// The repository `owner/name` on github.com.
    pub fn github(owner: &str, name: &str) -> Self {
        Self::on(GITHUB_COM, owner, name)
    }

    /// The repository `owner/name` on `host`, lowercased.
    pub fn on(host: &str, owner: &str, name: &str) -> Self {
        Self {
            host: host.to_ascii_lowercase(),
            owner: owner.to_ascii_lowercase(),
            name: name.to_ascii_lowercase(),
        }
    }

    /// The web URL of the repository, on its own host.
    pub fn url(&self) -> String {
        format!("https://{}/{}/{}", self.host, self.owner, self.name)
    }

    /// The web URL of `branch`'s tree, on the repository's own host.
    pub fn branch_url(&self, branch: &str) -> String {
        format!("{}/tree/{}", self.url(), escaped(branch))
    }

    /// The web URL of `tag`, on the repository's own host.
    pub fn tag_url(&self, tag: &str) -> String {
        format!("{}/releases/tag/{}", self.url(), escaped(tag))
    }

    /// The web URL of workflow run `id`, on the repository's own host.
    pub fn run_url(&self, id: u64) -> String {
        format!("{}/actions/runs/{id}", self.url())
    }

    /// The web URL of pull request `number`, on the repository's own host.
    pub fn pull_url(&self, number: u64) -> String {
        format!("{}/pull/{number}", self.url())
    }

    /// The GitHub repository a remote URL names: HTTPS, `ssh://` or
    /// scp-like `git@github.com:owner/name`, with or without `.git`, on
    /// github.com or a known Enterprise host of `hosts`.
    pub fn from_url(hosts: &Hosts, url: &str) -> Option<Self> {
        let url = url.trim();
        let rest = if let Some((scheme, rest)) = url.split_once("://") {
            if !matches!(scheme, "https" | "http" | "ssh" | "git" | "git+ssh") {
                return None;
            }
            let (authority, path) = rest.split_once('/')?;
            let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
            let host = host.split_once(':').map_or(host, |(h, _)| h);
            if !hosts.is_github(host) {
                return None;
            }
            (host, path)
        } else {
            let (authority, path) = url.split_once(':')?;
            let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
            if !hosts.is_github(host) || path.starts_with('/') {
                return None;
            }
            (host, path)
        };
        Self::in_host(rest.0, rest.1)
    }

    /// The repository at `path`, `owner/name` with or without `.git`, on
    /// `host`, which is taken to be GitHub's.
    pub fn in_host(host: &str, path: &str) -> Option<Self> {
        let path = path.trim_end_matches('/');
        let path = path.strip_suffix(".git").unwrap_or(path);
        let (owner, name) = path.split_once('/')?;
        let valid = |s: &str| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        };
        (valid(owner) && valid(name)).then(|| Self::on(host, owner, name))
    }
}

/// A ref's name in a URL's path.
fn escaped(name: &str) -> String {
    let mut path = String::new();
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            path.push(b as char)
        } else {
            path.push_str(&format!("%{b:02X}"))
        }
    }
    path
}

/// What to look up for a branch: its pull requests from `head`'s `branch`
/// into any of `bases`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Lookup {
    pub head: Repo,
    pub branch: String,
    /// `head` among them.
    pub bases: Vec<Repo>,
}

/// A local branch's lookup and the remote-tracking ref that moves when it
/// is pushed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub lookup: Lookup,
    /// `refs/remotes/<remote>/<branch>`.
    pub tracking: String,
}

/// A repository's GitHub remotes and branch refs, as git has them locally.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Refs {
    /// GitHub remotes by name, as fetched from.
    remotes: BTreeMap<String, Repo>,
    /// Push URLs that differ from the fetch URL, by remote name: `None`
    /// when not on GitHub.
    pushes: HashMap<String, Option<Repo>>,
    /// Local branches by name.
    branches: HashMap<String, BranchRefs>,
    /// Object IDs of remote-tracking refs, by full name.
    oids: HashMap<String, String>,
    /// Each remote's default branch, from `refs/remotes/<remote>/HEAD`.
    defaults: HashMap<String, String>,
    /// Every remote's fetch URL, GitHub's or not, by name.
    urls: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct BranchRefs {
    push_remote: String,
    push: String,
    upstream_remote: String,
    upstream: String,
}

/// The prefix of the remotes added for pull requests' forks.
pub const FORK_REMOTE: &str = "fork-";

/// The local branch a fork's pull request `number` from branch `head_ref`
/// is checked out as.
pub fn fork_branch(number: u64, head_ref: &str) -> String {
    format!("pr-{number}-{head_ref}")
}

/// `git for-each-ref`'s format for [`Refs::parse`].
const REFS_FORMAT: &str = "--format=%(refname)%00%(objectname)%00%(push:remotename)%00%(push)%00%(upstream:remotename)%00%(upstream)%00%(symref)";

impl Refs {
    /// Reads the remotes and refs of the repository at `dir`, learning
    /// into `hosts` the Enterprise hosts `tools`' `gh` is signed in to.
    pub fn read(
        tools: &Tools,
        hosts: &Hosts,
        dir: &Path,
        timeout: Duration,
    ) -> Result<Self, String> {
        hosts.learn_tools(tools);
        let deadline = Instant::now() + timeout;
        let remotes = crate::diff::git(tools, dir, &["remote", "-v"], &[], deadline)?;
        let refs = crate::diff::git(
            tools,
            dir,
            &["for-each-ref", REFS_FORMAT, "refs/heads", "refs/remotes"],
            &[],
            deadline,
        )?;
        Ok(Self::parse(
            hosts,
            &String::from_utf8_lossy(&remotes),
            &String::from_utf8_lossy(&refs),
        ))
    }

    /// Parses `git remote -v` and `git for-each-ref` in [`REFS_FORMAT`].
    pub fn parse(hosts: &Hosts, remotes: &str, refs: &str) -> Self {
        let mut out = Self::default();
        let mut fetches = HashMap::new();
        let mut pushes = Vec::new();
        for line in remotes.lines() {
            let mut fields = line.split_whitespace();
            match (fields.next(), fields.next(), fields.next()) {
                (Some(name), Some(url), Some("(fetch)")) => {
                    fetches.insert(name, url);
                    out.urls.insert(name.to_owned(), url.to_owned());
                    if let Some(repo) = Repo::from_url(hosts, url) {
                        out.remotes.insert(name.to_owned(), repo);
                    }
                }
                (Some(name), Some(url), Some("(push)")) => pushes.push((name, url)),
                _ => {}
            }
        }
        for (name, url) in pushes {
            if fetches.get(name) != Some(&url) {
                out.pushes
                    .insert(name.to_owned(), Repo::from_url(hosts, url));
            }
        }
        for line in refs.lines() {
            let f: Vec<&str> = line.split('\0').collect();
            let [
                name,
                oid,
                push_remote,
                push,
                upstream_remote,
                upstream,
                symref,
            ] = f[..]
            else {
                continue;
            };
            if let Some(branch) = name.strip_prefix("refs/heads/") {
                out.branches.insert(
                    branch.to_owned(),
                    BranchRefs {
                        push_remote: push_remote.to_owned(),
                        push: push.to_owned(),
                        upstream_remote: upstream_remote.to_owned(),
                        upstream: upstream.to_owned(),
                    },
                );
            } else if let Some(remote) = name
                .strip_prefix("refs/remotes/")
                .and_then(|r| r.strip_suffix("/HEAD"))
            {
                let default = symref.strip_prefix(&format!("refs/remotes/{remote}/"));
                if let Some(default) = default {
                    out.defaults.insert(remote.to_owned(), default.to_owned());
                }
            } else {
                out.oids.insert(name.to_owned(), oid.to_owned());
            }
        }
        out
    }

    /// Whether the repository has a GitHub remote.
    pub fn on_github(&self) -> bool {
        !self.remotes.is_empty()
    }

    /// The object ID of a remote-tracking ref, if it exists.
    pub fn oid(&self, tracking: &str) -> Option<&str> {
        self.oids.get(tracking).map(String::as_str)
    }

    /// The remote of the repository whose pull requests the project
    /// works on: `upstream`, else `origin`, else its only GitHub remote.
    pub fn base(&self) -> Option<(&str, &Repo)> {
        for name in ["upstream", "origin"] {
            if let Some((name, repo)) = self.remotes.get_key_value(name) {
                return Some((name, repo));
            }
        }
        // Remotes added for pull requests' forks don't count.
        let mut all = self
            .remotes
            .iter()
            .filter(|(name, _)| !name.starts_with(FORK_REMOTE));
        match (all.next(), all.next()) {
            (Some((name, repo)), None) => Some((name, repo)),
            _ => None,
        }
    }

    /// A remote that fetches from `repo`: one that pushes there too
    /// first, then `upstream` or `origin`, then by name.
    pub fn remote_for(&self, repo: &Repo) -> Option<&str> {
        let pushes = |name: &str| {
            self.pushes
                .get(name)
                .is_none_or(|p| p.as_ref() == Some(repo))
        };
        let mut found: Vec<&str> = ["upstream", "origin"]
            .into_iter()
            .chain(self.remotes.keys().map(String::as_str))
            .filter(|name| self.remotes.get(*name) == Some(repo))
            .collect();
        found.sort_by_key(|name| !pushes(name));
        let name = found.first()?;
        self.remotes.get_key_value(*name).map(|(n, _)| n.as_str())
    }

    /// Whether remote `name` fetches from `repo` and pushes there too.
    pub fn pushes_to(&self, name: &str, repo: &Repo) -> bool {
        self.remotes.get(name) == Some(repo)
            && self
                .pushes
                .get(name)
                .is_none_or(|p| p.as_ref() == Some(repo))
    }

    /// Whether `branch`, or any branch it would be a directory of in
    /// `refs/heads`, or one in it, exists.
    pub fn branch_conflicts(&self, branch: &str) -> bool {
        self.branches.keys().any(|b| {
            b == branch
                || b.strip_prefix(branch).is_some_and(|r| r.starts_with('/'))
                || branch
                    .strip_prefix(b.as_str())
                    .is_some_and(|r| r.starts_with('/'))
        })
    }

    /// Whether local `branch` has an upstream.
    pub fn has_upstream(&self, branch: &str) -> bool {
        self.branches
            .get(branch)
            .is_some_and(|b| !b.upstream.is_empty())
    }

    /// The GitHub repository remote `name` fetches from.
    pub fn repo(&self, name: &str) -> Option<&Repo> {
        self.remotes.get(name)
    }

    /// The fetch URL of remote `name`, on GitHub or not.
    pub fn url(&self, name: &str) -> Option<&str> {
        self.urls.get(name).map(String::as_str)
    }

    /// The local branches whose upstream is `repo`'s branch `name`, sorted,
    /// without those only made from it as a default branch.
    pub fn tracking(&self, repo: &Repo, name: &str) -> Vec<&str> {
        let mut found: Vec<&str> = self
            .branches
            .iter()
            .filter(|(b, refs)| {
                self.tracks(b, repo, name)
                    && (*b == name || !self.made_from(b, &refs.upstream_remote, name))
            })
            .map(|(b, _)| b.as_str())
            .collect();
        found.sort_unstable();
        found
    }

    /// The local branch that is the head of a pull request to `base` from
    /// its own branch `name`, or from that of `fork`, an owner's login. Not
    /// one that only shares its name: that is of something else if it
    /// tracks something else, or if the pull request is a fork's.
    pub fn pull_branch(&self, base: &Repo, fork: &str, name: &str) -> Option<&str> {
        if name.is_empty() {
            return None;
        }
        if fork.is_empty() {
            let tracking = self.tracking(base, name);
            let own = self.branches.get_key_value(name).map(|(b, _)| b.as_str());
            return tracking
                .iter()
                .find(|b| **b == name)
                .or(tracking.first())
                .copied()
                .or_else(|| own.filter(|b| !self.has_upstream(b)));
        }
        let mut found: Vec<&str> = (self.branches.iter())
            .filter(|(_, refs)| {
                (self.remotes.get(&refs.upstream_remote)).is_some_and(|r| {
                    r != base && r.host == base.host && r.owner.eq_ignore_ascii_case(fork)
                }) && refs.upstream == format!("refs/remotes/{}/{name}", refs.upstream_remote)
            })
            .map(|(b, _)| b.as_str())
            .collect();
        found.sort_unstable();
        found.first().copied()
    }

    /// Whether local branch `name` exists.
    pub fn has_branch(&self, name: &str) -> bool {
        self.branches.contains_key(name)
    }

    /// Whether local `branch`'s upstream is `repo`'s branch `name`.
    pub fn tracks(&self, branch: &str, repo: &Repo, name: &str) -> bool {
        self.branches.get(branch).is_some_and(|b| {
            self.remotes.get(&b.upstream_remote) == Some(repo)
                && b.upstream == format!("refs/remotes/{}/{name}", b.upstream_remote)
        })
    }

    /// `remote`'s default branch, fetched: the one its `HEAD` ref names,
    /// else without one `main` or `master`.
    pub fn default_branch(&self, remote: &str) -> Option<&str> {
        let fetched = |b: &str| {
            self.oids
                .contains_key(&format!("refs/remotes/{remote}/{b}"))
        };
        match self.defaults.get(remote) {
            Some(default) if fetched(default) => Some(default),
            Some(_) => None,
            None => ["main", "master"].into_iter().find(|b| fetched(b)),
        }
    }

    /// Every remote's default branch its `HEAD` ref names, whatever the
    /// remote's host.
    pub fn remote_defaults(&self) -> impl Iterator<Item = &str> {
        self.defaults.values().map(String::as_str)
    }

    /// Whether `branch` is `remote`'s default branch.
    pub fn is_default(&self, remote: &str, branch: &str) -> bool {
        match self.defaults.get(remote) {
            Some(default) => default == branch,
            None => matches!(branch, "main" | "master"),
        }
    }

    /// Whether `remote`'s branch `name`, tracked by local `branch`, is the
    /// default branch `branch` was made from. A branch named otherwise
    /// that tracks a fork's default branch, as a pull request's checkout
    /// does, isn't.
    fn made_from(&self, branch: &str, remote: &str, name: &str) -> bool {
        self.is_default(remote, name)
            && !self.checks_out(branch, remote, name)
            && (branch == name
                || !remote.starts_with(FORK_REMOTE)
                || self.defaults.contains_key(remote))
    }

    /// Whether `branch`, tracking `remote`'s branch `name`, is named as a
    /// pull request's checkout of it: as [`fork_branch`] does or, for a
    /// remote added for a fork, `<owner>-<name>`, either numbered or not.
    fn checks_out(&self, branch: &str, remote: &str, name: &str) -> bool {
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        let named = |rest: &str| {
            rest.strip_prefix(name)
                .is_some_and(|n| n.is_empty() || n.strip_prefix('-').is_some_and(digits))
        };
        let numbered = branch
            .strip_prefix("pr-")
            .and_then(|r| r.split_once('-'))
            .is_some_and(|(number, rest)| digits(number) && named(rest));
        let owned = || {
            remote.starts_with(FORK_REMOTE)
                && self.remotes.get(remote).is_some_and(|repo| {
                    branch
                        .strip_prefix(repo.owner.as_str())
                        .and_then(|r| r.strip_prefix('-'))
                        .is_some_and(named)
                })
        };
        numbered || owned()
    }

    /// The remote and remote branch local `branch` pushes to: its push or
    /// upstream ref, skipping the base it was made from unless `default`.
    /// A pull request's checkout under a name of its own is its upstream's:
    /// its push ref depends on the `push.default` where the refs were read.
    fn tracked(&self, branch: &str, default: bool) -> Option<(String, String)> {
        let refs = self.branches.get(branch).cloned().unwrap_or_default();
        if self.remotes.contains_key(&refs.upstream_remote)
            && let Some(name) = refs
                .upstream
                .strip_prefix(&format!("refs/remotes/{}/", refs.upstream_remote))
            && self.checks_out(branch, &refs.upstream_remote, name)
        {
            return Some((refs.upstream_remote.clone(), name.to_owned()));
        }
        let tracked = [
            (&refs.push_remote, &refs.push),
            (&refs.upstream_remote, &refs.upstream),
        ]
        .into_iter()
        .find_map(|(remote, tracking)| {
            self.remotes.get(remote.as_str())?;
            let name = tracking.strip_prefix(&format!("refs/remotes/{remote}/"))?;
            (default || !self.made_from(branch, remote, name))
                .then(|| (remote.clone(), name.to_owned()))
        });
        let (remote, name) = match tracked {
            Some(tracked) => tracked,
            None => {
                let remote = [refs.push_remote.as_str(), "origin"]
                    .into_iter()
                    .find(|r| self.remotes.contains_key(*r))
                    .map(str::to_owned)
                    .or_else(|| {
                        let mut all = self.remotes.keys();
                        match (all.next(), all.next()) {
                            (Some(only), None) => Some(only.clone()),
                            _ => None,
                        }
                    })?;
                (remote, branch.to_owned())
            }
        };
        Some((remote, name))
    }

    /// The GitHub repository pushes to `remote` go to.
    fn push_repo(&self, remote: &str) -> Option<Repo> {
        match self.pushes.get(remote) {
            Some(pushed) => pushed.clone(),
            None => self.remotes.get(remote).cloned(),
        }
    }

    /// The GitHub repository and branch a push of local `branch` updates,
    /// a remote's default branch included.
    pub fn pushed(&self, branch: &str) -> Option<(Repo, String)> {
        let (remote, name) = self.tracked(branch, true)?;
        Some((self.push_repo(&remote)?, name))
    }

    /// The GitHub repository of a checkout whatever it has checked out:
    /// where pushes to `origin` go, or to its only GitHub remote.
    pub fn home(&self) -> Option<Repo> {
        if self.remotes.contains_key("origin") {
            return self.push_repo("origin");
        }
        // Remotes added for pull requests' forks don't count.
        let mut all = self.remotes.keys().filter(|n| !n.starts_with(FORK_REMOTE));
        match (all.next(), all.next()) {
            (Some(only), None) => self.push_repo(only),
            _ => None,
        }
    }

    /// The remote-tracking refs of `repo`, as branch names and object IDs:
    /// what was last pushed or fetched, sorted.
    pub fn last_seen(&self, repo: &Repo) -> Vec<(&str, &str)> {
        let mut seen: Vec<(&str, &str)> = (self.oids.iter())
            .filter_map(|(name, oid)| {
                let rest = name.strip_prefix("refs/remotes/")?;
                let branch = self.remotes.keys().find_map(|remote| {
                    let branch = rest.strip_prefix(remote.as_str())?.strip_prefix('/')?;
                    (self.push_repo(remote).as_ref() == Some(repo)).then_some(branch)
                })?;
                Some((branch, oid.as_str()))
            })
            .collect();
        seen.sort_unstable();
        seen
    }

    /// What local `branch` pushes to on GitHub, if anywhere but a remote's
    /// default branch.
    pub fn target(&self, branch: &str) -> Option<Target> {
        // A tracked remote branch, unless it is the base the branch was
        // made from.
        let (remote, name) = self.tracked(branch, false)?;
        if self.made_from(branch, &remote, &name) {
            return None;
        }
        let fetched = &self.remotes[&remote];
        let head = self.push_repo(&remote)?;
        let mut bases = vec![head.clone()];
        if !bases.contains(fetched) {
            bases.push(fetched.clone());
        }
        for base in ["upstream", "origin"] {
            if let Some(repo) = self.remotes.get(base)
                && !bases.contains(repo)
            {
                bases.push(repo.clone());
            }
        }
        // A pull request is between repositories of one host.
        bases.retain(|b| b.host == head.host);
        Some(Target {
            tracking: format!("refs/remotes/{remote}/{name}"),
            lookup: Lookup {
                head,
                branch: name,
                bases,
            },
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PrState {
    Open,
    Draft,
    Merged,
    Closed,
}

/// The rollup of a pull request's head commit's checks and statuses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, Deserialize)]
pub enum Checks {
    Passing,
    Failing,
    Pending,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Review {
    Approved,
    ChangesRequested,
    Required,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PullRequest {
    pub number: u64,
    pub url: String,
    pub state: PrState,
    /// `None` when it has no checks.
    pub checks: Option<Checks>,
    pub review: Option<Review>,
    /// The commit its head branch points at, or pointed at when it was
    /// merged or closed, lowercase hex; empty if GitHub didn't say.
    pub head_sha: String,
    /// The repository and branch it merges into, if GitHub said.
    pub base: Option<(Repo, String)>,
    /// Empty if GitHub didn't say.
    pub title: String,
    /// The branch it merges from; empty if GitHub didn't say.
    pub head_branch: String,
    /// When it last changed, in Unix milliseconds, if GitHub said.
    pub updated_ms: Option<i64>,
    /// Whether it merges without conflicts, once GitHub knows.
    pub mergeable: Option<bool>,
    /// How many of the checks read pass, fail and run, in that order;
    /// `None` when it has no checks.
    pub check_counts: Option<[u32; 3]>,
    /// Failing checks, then running ones, at most [`CHECKS_KEPT`].
    pub check_runs: Vec<CheckRun>,
    /// Who approved or asked for changes, then whose review is requested.
    pub reviewers: Vec<(String, Review)>,
}

/// A check or commit status, by name.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CheckRun {
    pub name: String,
    pub state: Checks,
    /// Its details page, an `https` URL.
    pub url: Option<String>,
}

/// Why `gh` gave no answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GhError {
    /// No `gh` to run.
    Missing,
    /// `gh` has no credentials for the named host, or they were refused.
    Unauthenticated(String),
    /// The account can't see what was asked for, as gh says it.
    NoAccess(String),
    /// The organisation asked about wants the account to sign in with it,
    /// as gh says it, and the page to do that on, if gh named one.
    OrgSignIn(String, Option<String>),
    /// GitHub answers the account no more for a while, as gh says it, and
    /// until when, if that is [known](Self::with_reset).
    RateLimited(String, Option<i64>),
    /// GitHub couldn't be reached, as gh says it.
    Offline(String),
    /// gh was stopped for taking too long.
    TimedOut,
    /// Anything else, bad output among it.
    Failed(String),
}

impl fmt::Display for GhError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => f.write_str("gh is not installed"),
            Self::Unauthenticated(host) => write!(f, "gh is not signed in to {host}"),
            Self::TimedOut => f.write_str("gh timed out"),
            Self::NoAccess(e)
            | Self::OrgSignIn(e, _)
            | Self::RateLimited(e, _)
            | Self::Offline(e)
            | Self::Failed(e) => f.write_str(e),
        }
    }
}

impl GhError {
    /// The same, with when a rate limit `host` answered with ends, if it
    /// says.
    pub fn with_reset(self, tools: &Tools, gh: &Path, host: &str, timeout: Duration) -> Self {
        match self {
            Self::RateLimited(said, _) => {
                Self::RateLimited(said, limited_until(tools, gh, host, timeout))
            }
            error => error,
        }
    }
}

/// Each lookup's answer: its pull request, `Some(None)` when it has none,
/// and `None` when GitHub's answer for it is incomplete, or it said that
/// none of the repositories exists, as it does of those the account can't
/// see.
pub type Answers = Vec<Option<Option<PullRequest>>>;

/// Hosts whose GitHub rejected the card's fields in [`query`], such as an
/// older GitHub Enterprise Server: their pull requests are read with the
/// summary's fields alone.
#[derive(Clone, Debug, Default)]
pub struct SummaryHosts(BTreeSet<String>);

impl SummaryHosts {
    pub fn contains(&self, host: &str) -> bool {
        self.0.contains(&host.to_ascii_lowercase())
    }
}

/// Looks up `lookups`, all on one host, with one `gh api graphql` run,
/// which gets SIGTERM after `timeout`. A host that rejects the card's
/// fields is asked again without them, and from then on, through
/// `summary_hosts`.
pub fn pull_requests(
    tools: &Tools,
    gh: &Path,
    summary_hosts: &mut SummaryHosts,
    lookups: &[Lookup],
    timeout: Duration,
) -> Result<Answers, GhError> {
    if lookups.is_empty() {
        return Ok(Vec::new());
    }
    let host = &lookups[0].head.host;
    let mut card = !summary_hosts.contains(host);
    loop {
        let (query, vars) = query(lookups, card);
        let out = graphql(tools, gh, host, &query, &vars, timeout)?;
        if card && !out.status.success() && rejects_fields(&out.stdout) {
            summary_hosts.0.insert(host.to_ascii_lowercase());
            card = false;
            continue;
        }
        // A partial answer exits 1 too: what came back still counts.
        let parsed = parse(&out.stdout, lookups);
        if out.status.success() {
            return parsed;
        }
        return match parsed {
            Ok(answers) if answers.iter().any(Option::is_some) => Ok(answers),
            _ => Err(out.error()),
        };
    }
}

/// Whether GitHub refused a query for naming a field, argument or type its
/// schema lacks.
fn rejects_fields(stdout: &[u8]) -> bool {
    let Ok(response) = serde_json::from_slice::<Response>(stdout) else {
        return false;
    };
    response.data.is_none()
        && response.errors.iter().any(|e| {
            matches!(
                e.extensions.as_ref().and_then(|x| x.code.as_deref()),
                Some("undefinedField" | "argumentNotAccepted" | "undefinedType")
            )
        })
}

/// What gh prints before the page an organisation wants a sign-in on.
const SIGN_IN_AT: &str = "Authorize in your web browser:";

/// When `host` lets the account of `tools` make GraphQL requests again;
/// `None` if it has some left or doesn't say. Asking costs none.
fn limited_until(tools: &Tools, gh: &Path, host: &str, timeout: Duration) -> Option<i64> {
    #[derive(Deserialize)]
    struct Limits {
        resources: Resources,
    }
    #[derive(Deserialize)]
    struct Resources {
        graphql: Limit,
    }
    #[derive(Deserialize)]
    struct Limit {
        remaining: i64,
        /// In Unix seconds.
        reset: i64,
    }
    let out = rest(tools, gh, host, "rate_limit", timeout).ok()?;
    let limit = (serde_json::from_slice::<Limits>(&out.stdout)
        .ok()?
        .resources)
        .graphql;
    (out.status.success() && limit.remaining == 0).then_some(limit.reset * 1000)
}

/// What a `gh` run printed, and how it exited.
pub(crate) struct GhOutput {
    /// The host the run talked to.
    pub host: String,
    pub status: std::process::ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

impl GhOutput {
    /// Why the run failed, for a run that exited unsuccessfully.
    pub fn error(&self) -> GhError {
        if self.status.code() == Some(GH_NO_AUTH) || self.stderr.contains("HTTP 401") {
            return GhError::Unauthenticated(self.host.clone());
        }
        let said = format!("gh failed ({}): {}", self.status, self.stderr.trim());
        let says = |any: &[&str]| any.iter().any(|text| self.stderr.contains(text));
        // A limit is answered with 403 too.
        if says(&["rate limit"]) {
            GhError::RateLimited(said, None)
        } else if says(&[
            "error connecting to",
            "dial tcp",
            "no such host",
            "network is unreachable",
            "TLS handshake timeout",
            "i/o timeout",
            "connection reset by peer",
        ]) {
            GhError::Offline(said)
        } else if says(&["SAML enforcement", SIGN_IN_AT]) {
            let url = (self.stderr.lines())
                .find_map(|line| line.split_once(SIGN_IN_AT))
                .map(|(_, url)| url.trim().to_owned())
                .filter(|url| url.starts_with("https://"));
            GhError::OrgSignIn(said, url)
        } else if says(&[
            "Could not resolve to a",
            "HTTP 403",
            "HTTP 404",
            "Resource not accessible",
        ]) {
            GhError::NoAccess(said)
        } else {
            GhError::Failed(said)
        }
    }
}

/// Runs `gh api graphql` on `host` with `query` and its string variables
/// `vars`; the run gets SIGTERM after `timeout`.
pub(crate) fn graphql(
    tools: &Tools,
    gh: &Path,
    host: &str,
    query: &str,
    vars: &[(String, String)],
    timeout: Duration,
) -> Result<GhOutput, GhError> {
    let mut cmd = tools.command(gh);
    cmd.args(["api", "graphql", "--hostname", host, "-f"])
        .arg(format!("query={query}"));
    for (key, value) in vars {
        cmd.arg("-f").arg(format!("{key}={value}"));
    }
    run_gh(cmd, gh, host, timeout)
}

/// Reads `path` of `host`'s REST API with `gh api`, as [`graphql`] does.
pub(crate) fn rest(
    tools: &Tools,
    gh: &Path,
    host: &str,
    path: &str,
    timeout: Duration,
) -> Result<GhOutput, GhError> {
    let mut cmd = tools.command(gh);
    cmd.args(["api", "--method", "GET", "--hostname", host, path]);
    run_gh(cmd, gh, host, timeout)
}

fn run_gh(
    mut cmd: std::process::Command,
    gh: &Path,
    host: &str,
    timeout: Duration,
) -> Result<GhOutput, GhError> {
    cmd.env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("GH_NO_EXTENSION_UPDATE_NOTIFIER", "1")
        .env("GH_SPINNER_DISABLED", "1")
        .env("NO_COLOR", "1");
    let mut run = match Run::spawn(&mut cmd, STDOUT_CAP) {
        Ok(run) => run,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(GhError::Missing),
        Err(e) => return Err(GhError::Failed(format!("run {}: {e}", gh.display()))),
    };
    let status = run
        .wait(timeout)
        .map_err(|e| GhError::Failed(e.to_string()))?;
    let Some(status) = status else {
        return Err(GhError::TimedOut);
    };
    let stderr = run.log().text;
    if run.stdout_truncated || !run.stdout_eof {
        return Err(GhError::Failed(INCOMPLETE.into()));
    }
    Ok(GhOutput {
        host: host.to_owned(),
        status,
        stdout: std::mem::take(&mut run.stdout),
        stderr,
    })
}

/// The GraphQL document and its variables: per base repository `rI`, one
/// `pullRequests` connection `bJ` per lookup `J` into it. Names and
/// branches go only in variables. Without `card`, it asks only for the
/// fields of the badge's summary, which any GitHub has.
pub fn query(lookups: &[Lookup], card: bool) -> (String, Vec<(String, String)>) {
    let mut bases: Vec<&Repo> = Vec::new();
    for base in lookups.iter().flat_map(|l| &l.bases) {
        if !bases.contains(&base) {
            bases.push(base);
        }
    }
    let mut params = Vec::new();
    let mut vars = Vec::new();
    let mut body = String::new();
    for (j, lookup) in lookups.iter().enumerate() {
        params.push(format!("$b{j}:String!"));
        vars.push((format!("b{j}"), lookup.branch.clone()));
    }
    for (i, base) in bases.iter().enumerate() {
        params.push(format!("$o{i}:String!,$n{i}:String!"));
        vars.push((format!("o{i}"), base.owner.clone()));
        vars.push((format!("n{i}"), base.name.clone()));
        body.push_str(&format!("r{i}:repository(owner:$o{i},name:$n{i}){{"));
        for (j, lookup) in lookups.iter().enumerate() {
            if lookup.bases.contains(base) {
                body.push_str(&format!(
                    "b{j}:pullRequests(headRefName:$b{j},first:{PER_BRANCH},\
                     orderBy:{{field:CREATED_AT,direction:DESC}}){{nodes{{...P}}}}"
                ));
            }
        }
        body.push('}');
    }
    let summary = "number url state isDraft createdAt reviewDecision headRefOid \
                   baseRefName headRepository{nameWithOwner} \
                   baseRepository{nameWithOwner}";
    let fragment = if card {
        format!(
            "{summary} title updatedAt mergeable headRefName statusCheckRollup{{state \
             contexts(first:{CHECKS_READ}){{checkRunCountsByState{{state count}} \
             statusContextCountsByState{{state count}} nodes{{__typename \
             ...on CheckRun{{name status conclusion detailsUrl}} \
             ...on StatusContext{{context state targetUrl}}}}}}}} \
             latestOpinionatedReviews(first:{REVIEWERS_READ},writersOnly:true){{nodes{{state \
             author{{login}}}}}} reviewRequests(first:{REVIEWERS_READ}){{nodes{{requestedReviewer{{\
             ...on User{{login}} ...on Team{{name}} ...on Mannequin{{login}}}}}}}}"
        )
    } else {
        format!("{summary} statusCheckRollup{{state}}")
    };
    let query = format!(
        "query({}){{{body}}}fragment P on PullRequest{{{fragment}}}",
        params.join(",")
    );
    (query, vars)
}

#[derive(Deserialize)]
struct Response {
    #[serde(default)]
    data: Option<serde_json::Map<String, serde_json::Value>>,
    #[serde(default)]
    errors: Vec<GraphError>,
}

#[derive(Deserialize)]
struct GraphError {
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    path: Vec<serde_json::Value>,
    #[serde(default)]
    extensions: Option<Extensions>,
}

#[derive(Deserialize)]
struct Extensions {
    #[serde(default)]
    code: Option<String>,
}

/// The fields of a pull request that only the card shows. An answer
/// without them, or with an error inside one, still gives the summary.
const CARD_FIELDS: &[&str] = &[
    "title",
    "updatedAt",
    "mergeable",
    "headRefName",
    "latestOpinionatedReviews",
    "reviewRequests",
];

/// Reads a field only the card shows, which an older GitHub may leave
/// out, null or shape otherwise: what doesn't read is `None`.
fn lenient<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let value = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(value).ok())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Node {
    number: u64,
    url: String,
    state: String,
    #[serde(default)]
    is_draft: bool,
    /// ISO 8601 in UTC, so it sorts as text.
    #[serde(default)]
    created_at: String,
    #[serde(default)]
    review_decision: Option<String>,
    #[serde(default)]
    head_repository: Option<HeadRepo>,
    #[serde(default)]
    head_ref_oid: String,
    #[serde(default)]
    base_ref_name: String,
    #[serde(default)]
    base_repository: Option<HeadRepo>,
    #[serde(default)]
    status_check_rollup: Option<Rollup>,
    #[serde(default, deserialize_with = "lenient")]
    title: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    head_ref_name: Option<String>,
    /// ISO 8601 in UTC.
    #[serde(default, deserialize_with = "lenient")]
    updated_at: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    mergeable: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    latest_opinionated_reviews: Option<Nodes<ReviewNode>>,
    #[serde(default, deserialize_with = "lenient")]
    review_requests: Option<Nodes<RequestNode>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HeadRepo {
    name_with_owner: String,
}

#[derive(Deserialize)]
struct Rollup {
    state: String,
    #[serde(default, deserialize_with = "lenient")]
    contexts: Option<Contexts>,
}

/// The first of a rollup's contexts, and how many of all of them are in
/// each state.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Contexts {
    #[serde(default, deserialize_with = "lenient")]
    check_run_counts_by_state: Option<Vec<StateCount>>,
    #[serde(default, deserialize_with = "lenient")]
    status_context_counts_by_state: Option<Vec<StateCount>>,
    #[serde(default, deserialize_with = "lenient")]
    nodes: Option<Vec<Option<Context>>>,
}

#[derive(Deserialize)]
struct StateCount {
    state: String,
    count: u32,
}

#[derive(Deserialize)]
struct Nodes<T> {
    #[serde(default = "Vec::new")]
    nodes: Vec<Option<T>>,
}

/// A check run or a commit status: GitHub names their fields apart.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Context {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    conclusion: Option<String>,
    #[serde(default)]
    details_url: Option<String>,
    #[serde(default)]
    context: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    target_url: Option<String>,
}

impl Context {
    fn read(self) -> Option<CheckRun> {
        let (name, state, url) = match (self.name, self.context) {
            (Some(name), _) => {
                let state = match (self.status.as_deref(), self.conclusion.as_deref()) {
                    (Some("COMPLETED"), Some(conclusion)) => check_run_state(conclusion),
                    (Some("COMPLETED"), None) => Checks::Failing,
                    _ => Checks::Pending,
                };
                (name, state, self.details_url)
            }
            (None, Some(context)) => {
                let state = status_state(self.state.as_deref().unwrap_or_default());
                (context, state, self.target_url)
            }
            (None, None) => return None,
        };
        let url = url.filter(|u| u.starts_with("https://"));
        Some(CheckRun { name, state, url })
    }
}

/// A check run's conclusion, or its state in `checkRunCountsByState`.
fn check_run_state(state: &str) -> Checks {
    match state {
        "SUCCESS" | "NEUTRAL" | "SKIPPED" | "STALE" => Checks::Passing,
        "IN_PROGRESS" | "PENDING" | "QUEUED" | "WAITING" | "REQUESTED" => Checks::Pending,
        _ => Checks::Failing,
    }
}

/// A commit status's state.
fn status_state(state: &str) -> Checks {
    match state {
        "SUCCESS" => Checks::Passing,
        "FAILURE" | "ERROR" => Checks::Failing,
        _ => Checks::Pending,
    }
}

#[derive(Deserialize)]
struct ReviewNode {
    state: String,
    #[serde(default)]
    author: Option<Login>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RequestNode {
    #[serde(default)]
    requested_reviewer: Option<Login>,
}

/// A user's login or a team's name.
#[derive(Deserialize)]
struct Login {
    #[serde(default, alias = "name")]
    login: Option<String>,
}

#[derive(Deserialize)]
struct Connection {
    nodes: Vec<Option<Node>>,
}

/// Reads gh's answer to [`query`]`(lookups)`.
pub fn parse(stdout: &[u8], lookups: &[Lookup]) -> Result<Answers, GhError> {
    let response: Response = serde_json::from_slice(stdout)
        .map_err(|e| GhError::Failed(format!("gh printed unreadable JSON: {e}")))?;
    let Some(data) = response.data else {
        return Err(GhError::Failed("gh's answer has no data".into()));
    };
    let mut bases: Vec<&Repo> = Vec::new();
    for base in lookups.iter().flat_map(|l| &l.bases) {
        if !bases.contains(&base) {
            bases.push(base);
        }
    }
    // A repository GitHub says doesn't exist, or that the user can't see,
    // adds none to those of the others; any other error leaves it unknown.
    let missing = |alias: &str| {
        response.errors.iter().any(|e| {
            e.kind.as_deref() == Some("NOT_FOUND")
                && e.path.first().and_then(|p| p.as_str()) == Some(alias)
                && e.path.len() == 1
        })
    };
    // An error inside a lookup's connection, such as on a field of one of
    // its pull requests, leaves that lookup unknown, unless it is on a
    // field only the card shows and GitHub nulled no more than that.
    let failed = |alias: &str, branch: &str, repo: &serde_json::Value| {
        response.errors.iter().any(|e| {
            e.path.first().and_then(|p| p.as_str()) == Some(alias)
                && e.path.get(1).and_then(|p| p.as_str()) == Some(branch)
                && !card_only(&e.path, repo)
        })
    };
    let answers = lookups
        .iter()
        .enumerate()
        .map(|(j, lookup)| {
            let mut nodes = Vec::new();
            let mut any = false;
            for base in &lookup.bases {
                let i = bases.iter().position(|b| b == &base)?;
                let alias = format!("r{i}");
                match data.get(&alias) {
                    Some(serde_json::Value::Null) if missing(&alias) => continue,
                    Some(repo) => {
                        any = true;
                        let branch = format!("b{j}");
                        if failed(&alias, &branch, repo) {
                            return None;
                        }
                        let conn = repo.get(&branch)?;
                        let conn: Connection = serde_json::from_value(conn.clone()).ok()?;
                        nodes.extend(conn.nodes.into_iter().flatten());
                    }
                    None => return None,
                }
            }
            any.then(|| choose(lookup, nodes))
        })
        .collect();
    Ok(answers)
}

/// Whether an error at `path`, `[rI, bJ, "nodes", K, ...]`, is on a field
/// only the card shows, under a pull request or rollup still in `repo`.
fn card_only(path: &[serde_json::Value], repo: &serde_json::Value) -> bool {
    let name = |at: usize| path.get(at).and_then(|p| p.as_str());
    let parent = match (name(4), name(5)) {
        (Some(field), _) if CARD_FIELDS.contains(&field) => 4,
        (Some("statusCheckRollup"), Some("contexts")) => 5,
        _ => return false,
    };
    if name(2) != Some("nodes") {
        return false;
    }
    let mut at = repo;
    for step in &path[1..parent] {
        let next = match step {
            serde_json::Value::String(key) => at.get(key),
            serde_json::Value::Number(i) => i.as_u64().and_then(|i| at.get(i as usize)),
            _ => None,
        };
        match next {
            Some(value) if !value.is_null() => at = value,
            _ => return false,
        }
    }
    true
}

/// The pull request from the lookup's head repository: the newest open
/// one, else the newest. Its URL is on the lookup's host, to be opened safely.
fn choose(lookup: &Lookup, nodes: Vec<Node>) -> Option<PullRequest> {
    let host = lookup.head.host.as_str();
    let head = format!("{}/{}", lookup.head.owner, lookup.head.name);
    let site = format!("https://{host}/");
    nodes
        .into_iter()
        .filter(|n| {
            n.head_repository
                .as_ref()
                .is_some_and(|r| r.name_with_owner.eq_ignore_ascii_case(&head))
                && n.url.starts_with(&site)
        })
        .filter_map(|n| {
            let state = match (n.state.as_str(), n.is_draft) {
                ("OPEN", true) => PrState::Draft,
                ("OPEN", false) => PrState::Open,
                ("MERGED", _) => PrState::Merged,
                ("CLOSED", _) => PrState::Closed,
                _ => return None,
            };
            let (rollup, contexts) = match n.status_check_rollup {
                Some(r) => (Some(r.state), r.contexts),
                None => (None, None),
            };
            let checks = rollup.and_then(|r| match r.as_str() {
                "SUCCESS" => Some(Checks::Passing),
                "FAILURE" | "ERROR" => Some(Checks::Failing),
                "PENDING" | "EXPECTED" => Some(Checks::Pending),
                _ => None,
            });
            let review = n.review_decision.as_deref().and_then(|r| match r {
                "APPROVED" => Some(Review::Approved),
                "CHANGES_REQUESTED" => Some(Review::ChangesRequested),
                "REVIEW_REQUIRED" => Some(Review::Required),
                _ => None,
            });
            let open = matches!(state, PrState::Open | PrState::Draft);
            let base = n
                .base_repository
                .and_then(|r| {
                    let (owner, name) = r.name_with_owner.split_once('/')?;
                    Some(Repo::on(host, owner, name))
                })
                .filter(|_| !n.base_ref_name.is_empty())
                .map(|repo| (repo, n.base_ref_name));
            let (by_state, runs) = match contexts {
                Some(c) => (
                    c.check_run_counts_by_state
                        .zip(c.status_context_counts_by_state),
                    c.nodes.unwrap_or_default(),
                ),
                None => (None, Vec::new()),
            };
            let runs: Vec<CheckRun> = runs
                .into_iter()
                .flatten()
                .filter_map(Context::read)
                .collect();
            // All the checks, not only those read, are counted where GitHub
            // says how many are in each state.
            let check_counts = match by_state {
                Some((check_runs, statuses)) => {
                    let mut counts = [0; 3];
                    let states = (check_runs
                        .iter()
                        .map(|c| (check_run_state(&c.state), c.count)))
                    .chain(statuses.iter().map(|c| (status_state(&c.state), c.count)));
                    for (state, count) in states {
                        let at = match state {
                            Checks::Passing => 0,
                            Checks::Failing => 1,
                            Checks::Pending => 2,
                        };
                        counts[at] += count;
                    }
                    Some(counts)
                }
                None => {
                    let count = |s: Checks| runs.iter().filter(|r| r.state == s).count() as u32;
                    Some([
                        count(Checks::Passing),
                        count(Checks::Failing),
                        count(Checks::Pending),
                    ])
                }
            }
            .filter(|counts| counts.iter().any(|&c| c > 0));
            let mut check_runs: Vec<CheckRun> = Vec::new();
            for wanted in [Checks::Failing, Checks::Pending] {
                let more = runs.iter().filter(|r| r.state == wanted);
                check_runs.extend(more.cloned());
            }
            check_runs.truncate(CHECKS_KEPT);
            let mut reviewers: Vec<(String, Review)> = Vec::new();
            let reviews = n
                .latest_opinionated_reviews
                .into_iter()
                .flat_map(|r| r.nodes);
            for review in reviews.flatten() {
                let verdict = match review.state.as_str() {
                    "APPROVED" => Review::Approved,
                    "CHANGES_REQUESTED" => Review::ChangesRequested,
                    _ => continue,
                };
                if let Some(login) = review.author.and_then(|a| a.login) {
                    reviewers.push((login, verdict));
                }
            }
            let requests = n.review_requests.into_iter().flat_map(|r| r.nodes);
            for request in requests.flatten() {
                let Some(name) = request.requested_reviewer.and_then(|r| r.login) else {
                    continue;
                };
                // A re-request after a review supersedes it.
                reviewers.retain(|(n, _)| n != &name);
                reviewers.push((name, Review::Required));
            }
            let pr = PullRequest {
                number: n.number,
                url: n.url,
                state,
                checks,
                review,
                head_sha: Some(n.head_ref_oid)
                    .filter(|oid| oid.len() >= 40 && oid.bytes().all(|b| b.is_ascii_hexdigit()))
                    .map(|oid| oid.to_ascii_lowercase())
                    .unwrap_or_default(),
                base,
                title: n.title.unwrap_or_default(),
                head_branch: n.head_ref_name.unwrap_or_default(),
                updated_ms: n.updated_at.as_deref().and_then(unix_ms),
                mergeable: match n.mergeable.as_deref() {
                    Some("MERGEABLE") if open => Some(true),
                    Some("CONFLICTING") if open => Some(false),
                    _ => None,
                },
                check_counts,
                check_runs,
                reviewers,
            };
            Some(((open, n.created_at, n.number), pr))
        })
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, pr)| pr)
}

/// `at`, GitHub's `YYYY-MM-DDTHH:MM:SSZ`, in Unix milliseconds.
pub(crate) fn unix_ms(at: &str) -> Option<i64> {
    let b = at.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || !at.ends_with('Z') {
        return None;
    }
    let num = |r: std::ops::Range<usize>| at.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, mi, s) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Howard Hinnant's days_from_civil.
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 24 + h) * 60 + mi) * 60_000 + s * 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(s: &str) -> Repo {
        let (owner, name) = s.split_once('/').unwrap();
        Repo::github(owner, name)
    }

    #[test]
    fn enterprise_hosts_count_once_known() {
        let url = "git@ghe.example.test:Org/Repo.git";
        let hosts = Hosts::default();
        assert_eq!(Repo::from_url(&hosts, url), None);
        assert!(hosts.learn("GHE.example.test"));
        let repo = Repo::from_url(&hosts, url).unwrap();
        assert_eq!(repo, Repo::on("ghe.example.test", "org", "repo"));
        assert_eq!(repo.to_string(), "ghe.example.test/org/repo");
        assert_eq!(Repo::github("o", "n").to_string(), "o/n");
        // A handle shares what it learns; another set knows nothing of it.
        assert!(Repo::from_url(&hosts.clone(), url).is_some());
        assert_eq!(Repo::from_url(&Hosts::default(), url), None);
    }

    /// The hosts of the tools' own environment count, not this process's.
    #[test]
    fn enterprise_hosts_are_learned_from_the_tools_environment() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("gh");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("hosts.yml"),
            "signed-in.acme.test:\n    user: me\n",
        )
        .unwrap();
        let tools = Tools {
            git: "git".into(),
            env: vec![
                ("GH_HOST".into(), "GH-HOST.acme.test".into()),
                ("XDG_CONFIG_HOME".into(), tmp.path().into()),
            ],
            lease: None,
            worktree: Default::default(),
        };
        let hosts = Hosts::default();
        let known =
            |host: &str| Repo::from_url(&hosts, &format!("https://{host}/acme/widget")).is_some();
        assert!(!known("gh-host.acme.test") && !known("signed-in.acme.test"));
        hosts.learn_tools(&tools);
        assert!(known("gh-host.acme.test") && known("signed-in.acme.test"));
    }

    #[test]
    fn gh_hosts_are_the_top_level_keys_of_its_hosts_file() {
        let text = "github.com:\n    user: me\n    git_protocol: ssh\n\
                    ghe.example.test:\n    users:\n        me:\n";
        let hosts: Vec<String> = config_hosts(text).collect();
        assert_eq!(hosts, ["github.com", "ghe.example.test"]);
    }

    #[test]
    fn remote_urls_name_github_repositories() {
        for url in [
            "git@github.com:Acme/Widget.git",
            "https://github.com/acme/widget",
            "https://github.com/acme/widget.git/",
            "https://token@github.com/acme/widget.git",
            "ssh://git@github.com/acme/widget.git",
            "ssh://git@github.com:22/acme/widget",
            "git://github.com/acme/widget.git",
        ] {
            assert_eq!(
                Repo::from_url(&Hosts::default(), url),
                Some(repo("acme/widget")),
                "{url}"
            );
        }
        for url in [
            "git@gitlab.com:acme/widget.git",
            "https://github.example.com/acme/widget",
            "/srv/git/widget.git",
            "../widget",
            "file:///srv/git/widget.git",
            "https://github.com/acme",
        ] {
            assert_eq!(Repo::from_url(&Hosts::default(), url), None, "{url}");
        }
    }

    const REMOTES: &str = "\
origin\tgit@github.com:acme/widget.git (fetch)
origin\tgit@github.com:acme/widget.git (push)
contrib\thttps://github.com/contrib/widget.git (fetch)
contrib\thttps://github.com/contrib/widget.git (push)
local\t/srv/git/widget.git (fetch)
";

    fn refs_line(fields: [&str; 7]) -> String {
        fields.join("\0")
    }

    fn sample_refs() -> Refs {
        let refs = [
            // Pushes to its own name on origin.
            refs_line([
                "refs/heads/feat/a",
                "a1",
                "origin",
                "refs/remotes/origin/feat/a",
                "origin",
                "refs/remotes/origin/feat/a",
                "",
            ]),
            // Made from origin/main, which it tracks.
            refs_line([
                "refs/heads/fix-b",
                "b1",
                "origin",
                "refs/remotes/origin/main",
                "origin",
                "refs/remotes/origin/main",
                "",
            ]),
            // A contributor's branch, checked out under another name.
            refs_line([
                "refs/heads/review-c",
                "c1",
                "contrib",
                "refs/remotes/contrib/c",
                "contrib",
                "refs/remotes/contrib/c",
                "",
            ]),
            refs_line(["refs/heads/main", "m1", "", "", "", "", ""]),
            refs_line([
                "refs/remotes/origin/HEAD",
                "m1",
                "",
                "",
                "",
                "",
                "refs/remotes/origin/main",
            ]),
            refs_line(["refs/remotes/origin/feat/a", "a0", "", "", "", "", ""]),
        ]
        .join("\n");
        Refs::parse(&Hosts::default(), REMOTES, &refs)
    }

    #[test]
    fn a_branch_is_looked_up_where_it_pushes() {
        let refs = sample_refs();
        assert!(refs.on_github());
        let a = refs.target("feat/a").unwrap();
        assert_eq!(a.tracking, "refs/remotes/origin/feat/a");
        assert_eq!(a.lookup.head, repo("acme/widget"));
        assert_eq!(a.lookup.branch, "feat/a");
        assert_eq!(a.lookup.bases, vec![repo("acme/widget")]);
        assert_eq!(refs.oid(&a.tracking), Some("a0"));
        // Tracking the base it was made from: its own name on origin.
        let b = refs.target("fix-b").unwrap();
        assert_eq!(b.lookup.branch, "fix-b");
        assert_eq!(b.tracking, "refs/remotes/origin/fix-b");
        assert_eq!(refs.oid(&b.tracking), None);
        // A fork's branch, into origin.
        let c = refs.target("review-c").unwrap();
        assert_eq!(c.lookup.head, repo("contrib/widget"));
        assert_eq!(c.lookup.branch, "c");
        assert_eq!(
            c.lookup.bases,
            vec![repo("contrib/widget"), repo("acme/widget")]
        );
        // Unknown to git's refs: origin, by its own name.
        assert_eq!(refs.target("new").unwrap().lookup.branch, "new");
        // The default branch has no pull request of its own.
        assert_eq!(refs.target("main"), None);
        assert_eq!(
            repo("acme/widget").branch_url("fix/#42 é"),
            "https://github.com/acme/widget/tree/fix/%2342%20%C3%A9"
        );
        // Pushes update it all the same.
        assert_eq!(
            refs.pushed("main"),
            Some((repo("acme/widget"), "main".into()))
        );
        assert_eq!(
            refs.pushed("review-c"),
            Some((repo("contrib/widget"), "c".into()))
        );
    }

    #[test]
    fn without_origin_only_a_sole_github_remote_is_assumed() {
        let one = Refs::parse(
            &Hosts::default(),
            "fork\tgit@github.com:me/widget (fetch)\n",
            "",
        );
        assert_eq!(one.target("x").unwrap().lookup.head, repo("me/widget"));
        let two = Refs::parse(
            &Hosts::default(),
            "a\tgit@github.com:a/w (fetch)\nb\tgit@github.com:b/w (fetch)\n",
            "",
        );
        assert_eq!(two.target("x"), None);
        let none = Refs::parse(&Hosts::default(), "origin\t/srv/w.git (fetch)\n", "");
        assert!(!none.on_github());
        assert_eq!(none.target("x"), None);
    }

    #[test]
    fn without_a_remote_head_main_or_master_is_the_default_branch() {
        let refs = Refs::parse(
            &Hosts::default(),
            REMOTES,
            &[
                refs_line(["refs/heads/main", "m1", "", "", "", "", ""]),
                refs_line([
                    "refs/heads/fix-b",
                    "b1",
                    "origin",
                    "refs/remotes/origin/main",
                    "origin",
                    "refs/remotes/origin/main",
                    "",
                ]),
            ]
            .join("\n"),
        );
        assert_eq!(refs.target("main"), None);
        assert_eq!(refs.target("master"), None);
        assert_eq!(refs.target("fix-b").unwrap().lookup.branch, "fix-b");
    }

    #[test]
    fn a_pull_request_checkout_of_a_forks_main_is_looked_up() {
        let refs = Refs::parse(
            &Hosts::default(),
            "origin\tgit@github.com:acme/widget (fetch)\n\
             fork-bob\tgit@github.com:bob/widget (fetch)\n",
            &[
                refs_line(["refs/heads/main", "m1", "", "", "", "", ""]),
                refs_line([
                    "refs/heads/bob-main",
                    "b1",
                    "fork-bob",
                    "",
                    "fork-bob",
                    "refs/remotes/fork-bob/main",
                    "",
                ]),
                refs_line(["refs/heads/feat/a", "a1", "", "", "", "", ""]),
            ]
            .join("\n"),
        );
        let target = refs.target("bob-main").unwrap();
        assert_eq!(
            (target.lookup.head, target.lookup.branch.as_str()),
            (repo("bob/widget"), "main")
        );
        // Nor does it depend on where `push.default=current` would push,
        // or on the fork's HEAD, which `git pull` records.
        for branch in ["pr-3-main", "pr-3-main-2", "bob-main"] {
            let refs = Refs::parse(
                &Hosts::default(),
                "origin\tgit@github.com:acme/widget (fetch)\n\
                 fork-bob\tgit@github.com:bob/widget (fetch)\n",
                &[
                    refs_line([
                        &format!("refs/heads/{branch}"),
                        "b1",
                        "fork-bob",
                        &format!("refs/remotes/fork-bob/{branch}"),
                        "fork-bob",
                        "refs/remotes/fork-bob/main",
                        "",
                    ]),
                    refs_line([
                        "refs/remotes/fork-bob/HEAD",
                        "b1",
                        "",
                        "",
                        "",
                        "",
                        "refs/remotes/fork-bob/main",
                    ]),
                ]
                .join("\n"),
            );
            let target = refs.target(branch).unwrap();
            assert_eq!(
                (target.lookup.head, target.lookup.branch.as_str()),
                (repo("bob/widget"), "main"),
                "{branch}"
            );
            assert_eq!(target.tracking, "refs/remotes/fork-bob/main");
            assert_eq!(
                refs.pushed(branch),
                Some((repo("bob/widget"), "main".into()))
            );
            assert_eq!(refs.tracking(&repo("bob/widget"), "main"), [branch]);
        }
        // A remote added for a fork isn't the project's sole remote.
        let base = Refs::parse(
            &Hosts::default(),
            "acme\tgit@github.com:acme/widget (fetch)\n\
             fork-bob\tgit@github.com:bob/widget (fetch)\n",
            "",
        );
        assert_eq!(base.base().map(|(n, _)| n), Some("acme"));
        assert!(refs.pushes_to("fork-bob", &repo("bob/widget")));
        // A branch can't be a directory of another, nor have one.
        assert!(refs.branch_conflicts("feat"));
        assert!(refs.branch_conflicts("feat/a/b"));
        assert!(!refs.branch_conflicts("feat-a"));
    }

    #[test]
    fn a_pull_requests_branch_is_the_one_tracking_its_head() {
        let tracks = |local: &str, remote: &str, name: &str| {
            let of = format!("refs/remotes/{remote}/{name}");
            refs_line([
                &format!("refs/heads/{local}"),
                "a1",
                remote,
                &of,
                remote,
                &of,
                "",
            ])
        };
        let refs = [
            tracks("topic", "origin", "topic"),
            tracks("mine", "origin", "renamed"),
            tracks("other", "fork-bob", "elsewhere"),
            tracks("pr-7-patch", "fork-bob", "patch"),
            tracks("fix-b", "origin", "main"),
            refs_line(["refs/heads/plain", "p1", "", "", "", "", ""]),
        ]
        .join("\n");
        let refs = Refs::parse(
            &Hosts::default(),
            "origin\tgit@github.com:acme/widget (fetch)\n\
             fork-bob\tgit@github.com:bob/widget (fetch)\n",
            &refs,
        );
        let base = repo("acme/widget");
        let of = |fork: &str, name: &str| refs.pull_branch(&base, fork, name);
        assert_eq!(of("", "topic"), Some("topic"));
        assert_eq!(of("", "renamed"), Some("mine"));
        // Tracking nothing, the name is all there is to go by.
        assert_eq!(of("", "plain"), Some("plain"));
        assert_eq!(of("", "other"), None);
        // A branch made from main isn't a pull request from main.
        assert_eq!(of("", "main"), None);
        assert_eq!(of("Bob", "patch"), Some("pr-7-patch"));
        for name in ["topic", "plain"] {
            assert_eq!(of("bob", name), None, "{name}");
        }
        assert_eq!(of("ann", "patch"), None);
        assert_eq!(of("", ""), None);
    }

    #[test]
    fn a_remote_pushing_elsewhere_is_looked_up_where_it_pushes() {
        let refs = Refs::parse(
            &Hosts::default(),
            "origin\thttps://github.com/acme/widget (fetch)\n\
             origin\tgit@github.com:me/widget.git (push)\n",
            "",
        );
        let lookup = refs.target("x").unwrap().lookup;
        assert_eq!(lookup.head, repo("me/widget"));
        assert_eq!(lookup.bases, vec![repo("me/widget"), repo("acme/widget")]);
        let mirror = Refs::parse(
            &Hosts::default(),
            "origin\thttps://github.com/acme/widget (fetch)\n\
             origin\tgit@git.example.com:acme/widget.git (push)\n",
            "",
        );
        assert_eq!(mirror.target("x"), None);
    }

    fn lookup(head: &str, branch: &str, bases: &[&str]) -> Lookup {
        Lookup {
            head: repo(head),
            branch: branch.into(),
            bases: bases.iter().map(|b| repo(b)).collect(),
        }
    }

    #[test]
    fn the_query_batches_lookups_by_base_repository() {
        let lookups = [
            lookup("acme/widget", "feat/a", &["acme/widget"]),
            lookup("contrib/widget", "c", &["contrib/widget", "acme/widget"]),
        ];
        let (query, vars) = query(&lookups, true);
        assert!(query.starts_with(
            "query($b0:String!,$b1:String!,$o0:String!,$n0:String!,$o1:String!,$n1:String!){"
        ));
        assert!(
            query.contains("r0:repository(owner:$o0,name:$n0){b0:pullRequests(headRefName:$b0,")
        );
        assert!(
            query.contains("r1:repository(owner:$o1,name:$n1){b1:pullRequests(headRefName:$b1,")
        );
        // Into acme/widget, both; into contrib/widget, only its own.
        assert_eq!(query.matches("b1:pullRequests").count(), 2);
        assert_eq!(query.matches("b0:pullRequests").count(), 1);
        let vars: BTreeMap<_, _> = vars.into_iter().collect();
        assert_eq!(vars["b0"], "feat/a");
        assert_eq!(vars["o0"], "acme");
        assert_eq!(vars["o1"], "contrib");
        let (summary, _) = super::query(&lookups, false);
        let (_, summary) = summary.split_once("fragment P").unwrap();
        assert!(summary.contains("statusCheckRollup{state}"));
        for field in CARD_FIELDS {
            assert!(!summary.contains(field), "{field}");
        }
    }

    // Shapes of `gh api graphql` answers to `query`, recorded from GitHub
    // with names replaced.
    const ANSWER: &str = r#"{"data":{"r0":{
        "b0":{"nodes":[{"number":381,"url":"https://github.com/acme/widget/pull/381","state":"MERGED","isDraft":false,"reviewDecision":null,"headRefOid":"5d1c0a9e8f7b6c5d4e3f2a1b0c9d8e7f6a5b4c3d","baseRefName":"main","headRepository":{"nameWithOwner":"acme/widget"},"baseRepository":{"nameWithOwner":"Acme/Widget"},"statusCheckRollup":{"state":"SUCCESS"}}]},
        "b1":{"nodes":[{"number":374,"url":"https://github.com/acme/widget/pull/374","state":"OPEN","isDraft":false,"reviewDecision":"REVIEW_REQUIRED","headRepository":{"nameWithOwner":"Acme/Widget"},"statusCheckRollup":null}]},
        "b2":{"nodes":[]},
        "b3":{"nodes":[
            {"number":368,"url":"https://github.com/acme/widget/pull/368","state":"MERGED","isDraft":false,"reviewDecision":null,"headRepository":{"nameWithOwner":"someone/widget"},"statusCheckRollup":{"state":"SUCCESS"}},
            {"number":332,"url":"https://github.com/acme/widget/pull/332","state":"OPEN","isDraft":false,"reviewDecision":null,"headRepository":null,"statusCheckRollup":null}]},
        "b4":{"nodes":[
            {"number":490,"url":"https://github.com/acme/widget/pull/490","state":"CLOSED","isDraft":false,"reviewDecision":null,"headRepository":{"nameWithOwner":"acme/widget"},"statusCheckRollup":{"state":"FAILURE"}},
            {"number":482,"url":"https://github.com/acme/widget/pull/482","state":"OPEN","isDraft":true,"reviewDecision":"CHANGES_REQUESTED","headRepository":{"nameWithOwner":"acme/widget"},"statusCheckRollup":{"state":"PENDING"}},
            {"number":470,"url":"https://github.com/acme/widget/pull/470","state":"MERGED","isDraft":false,"reviewDecision":"APPROVED","headRepository":{"nameWithOwner":"acme/widget"},"statusCheckRollup":{"state":"ERROR"}}]}
    }}}"#;

    #[test]
    fn answers_pick_the_head_repositorys_newest_open_pull_request() {
        let lookups: Vec<Lookup> = ["merged", "open", "none", "main", "several"]
            .into_iter()
            .map(|b| lookup("acme/widget", b, &["acme/widget"]))
            .collect();
        let answers = parse(ANSWER.as_bytes(), &lookups).unwrap();
        let pr = |n: usize| answers[n].clone().unwrap();
        let merged = pr(0).unwrap();
        assert_eq!(
            (merged.number, merged.state, merged.checks, merged.review),
            (381, PrState::Merged, Some(Checks::Passing), None)
        );
        assert_eq!(merged.url, "https://github.com/acme/widget/pull/381");
        assert_eq!(merged.head_sha, "5d1c0a9e8f7b6c5d4e3f2a1b0c9d8e7f6a5b4c3d");
        assert_eq!(merged.base, Some((repo("acme/widget"), "main".into())));
        assert_eq!(pr(1).unwrap().base, None, "GitHub didn't say");
        let open = pr(1).unwrap();
        assert_eq!(
            (open.number, open.state, open.checks, open.review),
            (374, PrState::Open, None, Some(Review::Required))
        );
        assert_eq!(pr(2), None);
        // Other forks' branches of the same name, and a deleted fork's.
        assert_eq!(pr(3), None);
        // Open beats a newer closed one.
        let several = pr(4).unwrap();
        assert_eq!(
            (
                several.number,
                several.state,
                several.checks,
                several.review
            ),
            (
                482,
                PrState::Draft,
                Some(Checks::Pending),
                Some(Review::ChangesRequested)
            )
        );
    }

    #[test]
    fn a_partial_answer_leaves_only_the_failed_lookups_unknown() {
        // As GitHub answers a repository that doesn't exist, beside one
        // that does, and a connection it couldn't read.
        let answer = r#"{"data":{"r0":{"b0":{"nodes":[]},"b1":null},"r1":null},
            "errors":[{"type":"NOT_FOUND","path":["r1"],"locations":[{"line":1,"column":160}],
            "message":"Could not resolve to a Repository with the name 'gone/widget'."}]}"#;
        let lookups = [
            lookup("acme/widget", "a", &["acme/widget", "gone/widget"]),
            lookup("acme/widget", "b", &["acme/widget"]),
        ];
        let answers = parse(answer.as_bytes(), &lookups).unwrap();
        assert_eq!(answers, vec![Some(None), None]);
        // A repository missing for another reason is unknown.
        let answer = r#"{"data":{"r0":null},"errors":[{"type":"FORBIDDEN","path":["r0"]}]}"#;
        let one = [lookup("acme/widget", "a", &["acme/widget"])];
        assert_eq!(parse(answer.as_bytes(), &one).unwrap(), vec![None]);
        // Nor is it known of one that is in none the account can see.
        let answer = answer.replace("FORBIDDEN", "NOT_FOUND");
        assert_eq!(parse(answer.as_bytes(), &one).unwrap(), vec![None]);
    }

    #[test]
    fn the_newest_pull_request_wins_across_repositories() {
        // Numbers count per repository: the fork's #12 is newer than #500.
        let answer = r#"{"data":{"r0":{"b0":{"nodes":[
            {"number":12,"url":"https://github.com/me/widget/pull/12","state":"CLOSED","isDraft":false,"createdAt":"2026-11-02T10:00:00Z","headRepository":{"nameWithOwner":"me/widget"}},
            null]}},
            "r1":{"b0":{"nodes":[
            {"number":500,"url":"https://github.com/acme/widget/pull/500","state":"CLOSED","isDraft":false,"createdAt":"2026-10-01T10:00:00Z","headRepository":{"nameWithOwner":"me/widget"}},
            {"number":501,"url":"javascript:alert(1)","state":"CLOSED","isDraft":false,"createdAt":"2026-12-01T10:00:00Z","headRepository":{"nameWithOwner":"me/widget"}}]}}}}"#;
        let one = [lookup("me/widget", "x", &["me/widget", "acme/widget"])];
        let answers = parse(answer.as_bytes(), &one).unwrap();
        assert_eq!(answers[0].clone().unwrap().unwrap().number, 12);
    }

    #[test]
    fn a_pull_request_s_card_details_are_read() {
        let answer = r#"{"data":{"r0":{"b0":{"nodes":[{"number":9,"url":"https://github.com/acme/widget/pull/9",
            "title":"Add a widget","state":"OPEN","isDraft":false,"reviewDecision":"REVIEW_REQUIRED",
            "mergeable":"CONFLICTING","headRefName":"feat","baseRefName":"main",
            "updatedAt":"2026-12-15T10:30:00Z","headRepository":{"nameWithOwner":"acme/widget"},
            "baseRepository":{"nameWithOwner":"acme/widget"},
            "statusCheckRollup":{"state":"FAILURE","contexts":{"nodes":[
                {"__typename":"CheckRun","name":"build","status":"COMPLETED","conclusion":"SUCCESS","detailsUrl":"https://ci.example/1"},
                {"__typename":"CheckRun","name":"test","status":"COMPLETED","conclusion":"FAILURE","detailsUrl":"https://ci.example/2"},
                {"__typename":"CheckRun","name":"lint","status":"IN_PROGRESS","conclusion":null,"detailsUrl":"javascript:alert(1)"},
                {"__typename":"StatusContext","context":"ci/legacy","state":"ERROR","targetUrl":null},
                {"__typename":"CheckRun","name":"msrv","status":"COMPLETED","conclusion":"SKIPPED","detailsUrl":null}]}},
            "latestOpinionatedReviews":{"nodes":[{"state":"APPROVED","author":{"login":"ann"}},
                {"state":"CHANGES_REQUESTED","author":{"login":"bo"}},{"state":"COMMENTED","author":{"login":"cy"}}]},
            "reviewRequests":{"nodes":[{"requestedReviewer":{"login":"bo"}},{"requestedReviewer":{"name":"core"}}]}}]}}}}"#;
        let one = [lookup("acme/widget", "feat", &["acme/widget"])];
        let pr = parse(answer.as_bytes(), &one).unwrap()[0]
            .clone()
            .unwrap()
            .unwrap();
        assert_eq!(pr.title, "Add a widget");
        assert_eq!(pr.head_branch, "feat");
        assert_eq!(pr.updated_ms, Some(1_797_330_600_000));
        assert_eq!(pr.mergeable, Some(false));
        assert_eq!(pr.check_counts, Some([2, 2, 1]));
        let runs: Vec<(&str, Checks, Option<&str>)> = (pr.check_runs.iter())
            .map(|c| (c.name.as_str(), c.state, c.url.as_deref()))
            .collect();
        assert_eq!(
            runs,
            vec![
                ("test", Checks::Failing, Some("https://ci.example/2")),
                ("ci/legacy", Checks::Failing, None),
                // Only https links are kept.
                ("lint", Checks::Pending, None),
            ]
        );
        // A re-requested reviewer waits again; comments don't count.
        assert_eq!(
            pr.reviewers,
            vec![
                ("ann".to_owned(), Review::Approved),
                ("bo".to_owned(), Review::Required),
                ("core".to_owned(), Review::Required),
            ]
        );
    }

    #[test]
    fn counts_cover_every_check_not_only_those_read() {
        let answer = r#"{"data":{"r0":{"b0":{"nodes":[{"number":9,"url":"https://github.com/acme/widget/pull/9",
            "state":"OPEN","isDraft":false,"headRepository":{"nameWithOwner":"acme/widget"},
            "statusCheckRollup":{"state":"FAILURE","contexts":{
                "checkRunCountsByState":[{"state":"SUCCESS","count":11},{"state":"SKIPPED","count":41},
                    {"state":"FAILURE","count":2},{"state":"TIMED_OUT","count":1},{"state":"QUEUED","count":3},
                    {"state":"IN_PROGRESS","count":0}],
                "statusContextCountsByState":[{"state":"SUCCESS","count":2},{"state":"ERROR","count":1},
                    {"state":"EXPECTED","count":1}],
                "nodes":[{"__typename":"CheckRun","name":"test","status":"COMPLETED","conclusion":"FAILURE","detailsUrl":null}]}}}]}}}}"#;
        let one = [lookup("acme/widget", "feat", &["acme/widget"])];
        let pr = parse(answer.as_bytes(), &one).unwrap()[0]
            .clone()
            .unwrap()
            .unwrap();
        assert_eq!(pr.check_counts, Some([54, 4, 4]));
        assert_eq!(pr.check_runs.len(), 1);
    }

    #[test]
    fn missing_card_fields_leave_the_summary() {
        // Null, absent, misshapen, or nulled by an error: each card field
        // alone goes, and the pull request stays.
        let answer = r#"{"data":{"r0":{"b0":{"nodes":[{"number":9,"url":"https://github.com/acme/widget/pull/9",
            "title":null,"state":"OPEN","isDraft":false,"reviewDecision":"REVIEW_REQUIRED","updatedAt":5,
            "mergeable":null,"headRepository":{"nameWithOwner":"acme/widget"},
            "statusCheckRollup":{"state":"FAILURE","contexts":{"checkRunCountsByState":null,"nodes":null}},
            "latestOpinionatedReviews":null,"reviewRequests":{"nodes":[{"requestedReviewer":"core"}]}}]},
            "b1":{"nodes":[{"number":8,"url":"https://github.com/acme/widget/pull/8",
            "state":"OPEN","isDraft":true,"headRepository":{"nameWithOwner":"acme/widget"},
            "statusCheckRollup":{"state":"PENDING","contexts":null}}]},
            "b2":{"nodes":[null]}}},
            "errors":[{"type":"INTERNAL","path":["r0","b0","nodes",0,"latestOpinionatedReviews"]},
                {"type":"INTERNAL","path":["r0","b1","nodes",0,"statusCheckRollup","contexts"]},
                {"type":"INTERNAL","path":["r0","b2","nodes",0,"title"]}]}"#;
        let three = [
            lookup("acme/widget", "a", &["acme/widget"]),
            lookup("acme/widget", "b", &["acme/widget"]),
            lookup("acme/widget", "c", &["acme/widget"]),
        ];
        let answers = parse(answer.as_bytes(), &three).unwrap();
        let a = answers[0].clone().unwrap().unwrap();
        assert_eq!(
            (a.number, a.state, a.checks, a.review),
            (
                9,
                PrState::Open,
                Some(Checks::Failing),
                Some(Review::Required)
            )
        );
        assert_eq!(a.title, "");
        assert_eq!(a.updated_ms, None);
        assert_eq!(a.mergeable, None);
        assert_eq!(a.check_counts, None);
        assert!(a.check_runs.is_empty() && a.reviewers.is_empty());
        let b = answers[1].clone().unwrap().unwrap();
        assert_eq!(
            (b.number, b.state, b.checks),
            (8, PrState::Draft, Some(Checks::Pending))
        );
        // An error that nulled the whole pull request leaves it unknown.
        assert_eq!(answers[2], None);
    }

    #[cfg(unix)]
    #[test]
    fn a_host_rejecting_card_fields_is_asked_for_the_summary_from_then_on() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("log");
        let gh = dir.path().join("gh");
        let script = format!(
            r#"#!/bin/sh
case "$*" in
*latestOpinionatedReviews*)
    echo card >>'{log}'
    echo '{{"errors":[{{"path":["query","r0"],"extensions":{{"code":"undefinedField","typeName":"PullRequest","fieldName":"latestOpinionatedReviews"}},"message":"Field doesnt exist"}}]}}'
    exit 1;;
esac
echo summary >>'{log}'
echo '{{"data":{{"r0":{{"b0":{{"nodes":[{{"number":7,"url":"https://ghe.example/acme/widget/pull/7","state":"OPEN","isDraft":false,"reviewDecision":"APPROVED","headRepository":{{"nameWithOwner":"acme/widget"}},"statusCheckRollup":{{"state":"SUCCESS"}}}}]}}}}}}}}'
"#,
            log = log.display()
        );
        std::fs::write(&gh, script).unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let one = [Lookup {
            head: Repo::on("ghe.example", "acme", "widget"),
            branch: "a".into(),
            bases: vec![Repo::on("ghe.example", "acme", "widget")],
        }];
        let mut summary_hosts = SummaryHosts::default();
        let timeout = Duration::from_secs(10);
        for _ in 0..2 {
            let answers =
                pull_requests(&Tools::inherit(), &gh, &mut summary_hosts, &one, timeout).unwrap();
            let pr = answers[0].clone().unwrap().unwrap();
            assert_eq!(
                (pr.number, pr.checks, pr.review),
                (7, Some(Checks::Passing), Some(Review::Approved))
            );
        }
        assert!(summary_hosts.contains("ghe.example"));
        assert!(!summary_hosts.contains(GITHUB_COM));
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            "card\nsummary\nsummary\n"
        );
    }

    #[test]
    fn only_schema_errors_reject_the_card_fields() {
        assert!(rejects_fields(
            br#"{"errors":[{"extensions":{"code":"undefinedField"},"message":"x"}]}"#
        ));
        assert!(rejects_fields(
            br#"{"errors":[{"extensions":{"code":"argumentNotAccepted"},"message":"x"}]}"#
        ));
        assert!(!rejects_fields(
            br#"{"errors":[{"type":"RATE_LIMITED","message":"API rate limit exceeded"}]}"#
        ));
        assert!(!rejects_fields(
            br#"{"data":{"r0":null},"errors":[{"type":"NOT_FOUND","path":["r0"]}]}"#
        ));
        assert!(!rejects_fields(b"gh: not json"));
    }

    #[cfg(unix)]
    #[test]
    fn failures_are_told_apart_by_what_gh_prints() {
        use std::os::unix::process::ExitStatusExt as _;
        let error = |code: i32, stderr: &str| {
            GhOutput {
                host: "github.com".into(),
                status: std::process::ExitStatus::from_raw(code << 8),
                stdout: Vec::new(),
                stderr: stderr.into(),
            }
            .error()
        };
        let auth = "To get started with GitHub CLI, please run:  gh auth login";
        for (code, stderr) in [(4, auth), (1, "gh: Bad credentials (HTTP 401)")] {
            assert_eq!(
                error(code, stderr),
                GhError::Unauthenticated("github.com".into())
            );
        }
        for stderr in [
            "Post \"https://api.github.com/graphql\": proxyconnect tcp: dial tcp \
             127.0.0.1:9: connect: connection refused",
            "error connecting to nosuch.invalid\ncheck your internet connection or \
             https://githubstatus.com",
            "read tcp 10.0.0.2:5123->140.82.121.6:443: i/o timeout",
        ] {
            assert!(matches!(error(1, stderr), GhError::Offline(_)), "{stderr}");
        }
        let gone = "gh: Could not resolve to a Repository with the name 'github/none'.";
        assert!(matches!(error(1, gone), GhError::NoAccess(_)));
        let limited = "gh: API rate limit exceeded for user ID 1. (HTTP 403)";
        assert!(matches!(error(1, limited), GhError::RateLimited(..)));
        let saml = "gh: Resource protected by organization SAML enforcement. You must grant \
                    your OAuth token access to this organization. (HTTP 403)";
        assert!(matches!(error(1, saml), GhError::OrgSignIn(_, None)));
        let page = "https://github.com/orgs/acme/sso?authorization_request=A1";
        let named = format!("{saml}\nAuthorize in your web browser: {page}\n");
        assert!(matches!(error(1, &named), GhError::OrgSignIn(_, Some(url)) if url == page));
        assert!(matches!(error(1, "gh: HTTP 502"), GhError::Failed(_)));
    }

    #[test]
    fn github_times_are_read_as_unix_milliseconds() {
        assert_eq!(unix_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(unix_ms("2000-03-01T00:00:01Z"), Some(951_868_801_000));
        assert_eq!(unix_ms("2026-12-15T10:30:00Z"), Some(1_797_330_600_000));
        assert_eq!(unix_ms(""), None);
        assert_eq!(unix_ms("2026-13-01T00:00:00Z"), None);
    }

    #[test]
    fn an_error_inside_a_lookup_leaves_it_unknown() {
        let answer = r#"{"data":{"r0":{"b0":{"nodes":[{"number":7,"url":"https://github.com/acme/widget/pull/7","state":"OPEN","isDraft":false,"headRepository":{"nameWithOwner":"acme/widget"},"statusCheckRollup":null}]},"b1":{"nodes":[]}}},
            "errors":[{"type":"INTERNAL","path":["r0","b0","nodes",0,"statusCheckRollup"]}]}"#;
        let two = [
            lookup("acme/widget", "a", &["acme/widget"]),
            lookup("acme/widget", "b", &["acme/widget"]),
        ];
        assert_eq!(
            parse(answer.as_bytes(), &two).unwrap(),
            vec![None, Some(None)]
        );
    }

    #[test]
    fn an_answer_without_data_is_a_failure() {
        let one = [lookup("acme/widget", "a", &["acme/widget"])];
        for answer in [
            r#"{"message":"Bad credentials","documentation_url":"https://docs.github.com/rest","status":"401"}"#,
            r#"{"errors":[{"type":"RATE_LIMITED","message":"API rate limit exceeded"}]}"#,
            r#"{"data":{"r0":{"b0":{"nodes":["#,
            "",
        ] {
            assert!(
                matches!(parse(answer.as_bytes(), &one), Err(GhError::Failed(_))),
                "{answer}"
            );
        }
    }
}
