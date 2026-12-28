//! A local branch against the remote's copy of it, as last fetched.
//!
//! A branch made from the remote's copy while the local base is behind has
//! commits its base lacks that aren't its own. So has one made from commits
//! of the base that an update rewrote, to put them on top of the remote's.
//! What counts a branch's own commits therefore leaves out all of these
//! ([`not_own`]).

use std::path::Path;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::Tools;
use crate::diff::{git, trim_newline};

/// A remote's branch and the ref it is fetched into.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tracked {
    pub remote: String,
    /// The branch's name there.
    pub branch: String,
    /// The full name of the remote-tracking ref.
    pub reference: String,
}

impl Tracked {
    /// `<remote>/<branch>`, as shown.
    pub fn name(&self) -> String {
        format!("{}/{}", self.remote, self.branch)
    }
}

/// How a local branch stands to the remote's branch it tracks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Upstream {
    pub of: Tracked,
    /// The remote-tracking ref isn't here: never fetched, or pruned.
    pub gone: bool,
    /// Commits the local branch has that the remote's copy lacks.
    pub ahead: u64,
    /// Commits the remote's copy has that the local branch lacks.
    pub behind: u64,
}

/// The remote's branch that local branch `branch` tracks. `None` if it
/// tracks none, or a local one, or isn't a local branch.
pub fn upstream(
    tools: &Tools,
    dir: &Path,
    branch: &str,
    deadline: Instant,
) -> Result<Option<Upstream>, String> {
    copies(tools, dir, branch, deadline)?.upstream()
}

/// Where the commits of a local branch that an update rewrote are kept:
/// `<branch>/<the branch's commit after it>` is the one before it.
pub const REWRITTEN: &str = "refs/chasm/rewritten/";

/// An update of a branch that rewrote commits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rewritten {
    /// The ref that says so.
    pub reference: String,
    pub before: String,
    pub after: String,
}

/// Every update that rewrote commits of local branch `branch`.
pub fn rewritten(
    tools: &Tools,
    dir: &Path,
    branch: &str,
    deadline: Instant,
) -> Result<Vec<Rewritten>, String> {
    Ok(copies(tools, dir, branch, deadline)?.rewritten())
}

/// A local branch, `origin`'s branch of its name and what updates rewrote of
/// it, read in one call: every refresh of a project's worktrees asks for
/// them.
struct Copies {
    out: String,
    local: String,
    origin: String,
    /// What the names of its [`REWRITTEN`] refs start with.
    kept: String,
}

fn copies(tools: &Tools, dir: &Path, branch: &str, deadline: Instant) -> Result<Copies, String> {
    let local = format!("refs/heads/{branch}");
    let origin = format!("refs/remotes/origin/{branch}");
    let kept = format!("{REWRITTEN}{branch}/");
    let format = "--format=%(refname)%00%(objectname)%00%(upstream)%00%(upstream:remotename)%00\
                  %(upstream:remoteref)%00%(upstream:track,nobracket)";
    let args = ["for-each-ref", format, &local, &origin, &kept];
    let out = git(tools, dir, &args, &[], deadline)?;
    Ok(Copies {
        out: String::from_utf8_lossy(&out).into_owned(),
        local,
        origin,
        kept,
    })
}

impl Copies {
    /// The fields of the ref `name`. A pattern also matches what is below
    /// it, as `a/b` for `a`.
    fn fields(&self, name: &str) -> Option<Vec<&str>> {
        (self.out.lines())
            .map(|line| line.split('\0').collect::<Vec<_>>())
            .find(|fields| fields[0] == name)
    }

    fn commit(&self, name: &str) -> Option<&str> {
        self.fields(name)?.get(1).copied()
    }

    fn rewritten(&self) -> Vec<Rewritten> {
        (self.out.lines())
            .filter_map(|line| {
                let mut fields = line.split('\0');
                let (reference, before) = (fields.next()?, fields.next()?);
                Some(Rewritten {
                    reference: reference.to_owned(),
                    before: before.to_owned(),
                    after: reference.strip_prefix(&self.kept)?.to_owned(),
                })
            })
            .collect()
    }

    /// [`unmerged`].
    fn unmerged(
        &self,
        tools: &Tools,
        dir: &Path,
        deadline: Instant,
    ) -> Result<Option<String>, String> {
        if let Some(upstream) = self.upstream()? {
            return match upstream.behind {
                0 => Ok(None),
                _ => tip(tools, dir, &upstream.of, deadline).map(Some),
            };
        }
        let (Some(ours), Some(theirs)) = (self.commit(&self.local), self.commit(&self.origin))
        else {
            return Ok(None);
        };
        if ours == theirs {
            return Ok(None);
        }
        let range = format!("{ours}..{theirs}");
        let args = ["rev-list", "--count", &range];
        let lacks = git(tools, dir, &args, &[], deadline)?;
        Ok((trim_newline(&lacks) != b"0").then(|| theirs.to_owned()))
    }

    fn upstream(&self) -> Result<Option<Upstream>, String> {
        let Some(fields) = self.fields(&self.local) else {
            return Ok(None);
        };
        let [_, _, reference, remote, theirs, track] = fields[..] else {
            return Err(format!("for-each-ref printed {fields:?}"));
        };
        let Some(theirs) = theirs.strip_prefix("refs/heads/") else {
            return Ok(None);
        };
        // A local branch's remote is ".".
        if reference.is_empty() || remote.is_empty() || remote == "." {
            return Ok(None);
        }
        let count = |word: &str| {
            (track.split(", "))
                .find_map(|part| part.strip_prefix(word)?.trim().parse().ok())
                .unwrap_or(0)
        };
        Ok(Some(Upstream {
            of: Tracked {
                remote: remote.to_owned(),
                branch: theirs.to_owned(),
                reference: reference.to_owned(),
            },
            gone: track == "gone",
            ahead: count("ahead "),
            behind: count("behind "),
        }))
    }
}

/// The commit of the remote's copy of local branch `branch`, if that has
/// commits the branch lacks. For one that tracks none, that is `origin`'s
/// branch of its name.
pub fn unmerged(
    tools: &Tools,
    dir: &Path,
    branch: &str,
    deadline: Instant,
) -> Result<Option<String>, String> {
    copies(tools, dir, branch, deadline)?.unmerged(tools, dir, deadline)
}

/// The commits whose history isn't the own of a branch made from local
/// branch `branch`, though that lacks some of it: the remote's copy
/// ([`unmerged`]), and what the branch was before each update that rewrote
/// commits of it, for as long as it has what they became.
pub fn not_own(
    tools: &Tools,
    dir: &Path,
    branch: &str,
    deadline: Instant,
) -> Result<Vec<String>, String> {
    let copies = copies(tools, dir, branch, deadline)?;
    let mut left = copies.rewritten();
    let mut out = Vec::new();
    // An update may have rewritten what an earlier one left.
    let mut has = vec![format!("refs/heads/{branch}")];
    let mut at = 0;
    while at < left.len() {
        match within(tools, dir, &left[at].after, &has, deadline)? {
            true => {
                let before = left.swap_remove(at).before;
                has.push(before.clone());
                out.push(before);
                at = 0;
            }
            false => at += 1,
        }
    }
    out.extend(copies.unmerged(tools, dir, deadline)?);
    Ok(out)
}

/// Whether one of `tips` has `commit`, which may be gone.
fn within(
    tools: &Tools,
    dir: &Path,
    commit: &str,
    tips: &[String],
    deadline: Instant,
) -> Result<bool, String> {
    let mut args = vec!["rev-list", "--max-count=1", commit, "--not"];
    args.extend(tips.iter().map(String::as_str));
    match git(tools, dir, &args, &[], deadline) {
        Ok(out) => Ok(out.is_empty()),
        Err(e) if Instant::now() >= deadline => Err(e),
        Err(_) => Ok(false),
    }
}

/// The commit of the remote's branch `of`, as last fetched.
pub fn tip(tools: &Tools, dir: &Path, of: &Tracked, deadline: Instant) -> Result<String, String> {
    let rev = format!("{}^{{commit}}", of.reference);
    let args = ["rev-parse", "--verify", "--quiet", &rev];
    let out = git(tools, dir, &args, &[], deadline)?;
    Ok(String::from_utf8_lossy(trim_newline(&out)).into_owned())
}
