//! A local branch against the remote's copy of it, as last fetched.
//!
//! A branch made from the remote's copy while the local base is behind has
//! commits its base lacks that aren't its own. What counts a branch's own
//! commits therefore leaves out those of both copies ([`unmerged`]).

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
    let local = format!("refs/heads/{branch}");
    let format = "--format=%(refname)%00%(upstream)%00%(upstream:remotename)%00\
                  %(upstream:remoteref)%00%(upstream:track,nobracket)";
    let out = git(tools, dir, &["for-each-ref", format, &local], &[], deadline)?;
    let out = String::from_utf8_lossy(trim_newline(&out)).into_owned();
    // A pattern also matches what is below it, as `a/b` for `a`.
    let Some(line) = out.lines().find(|l| l.split('\0').next() == Some(&*local)) else {
        return Ok(None);
    };
    let fields: Vec<&str> = line.split('\0').collect();
    let [_, reference, remote, theirs, track] = fields[..] else {
        return Err(format!("for-each-ref printed {line:?}"));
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

/// The commit of the remote's copy of local branch `branch`, if that has
/// commits the branch lacks.
pub fn unmerged(
    tools: &Tools,
    dir: &Path,
    branch: &str,
    deadline: Instant,
) -> Result<Option<String>, String> {
    let Some(upstream) = upstream(tools, dir, branch, deadline)?.filter(|u| u.behind > 0) else {
        return Ok(None);
    };
    tip(tools, dir, &upstream.of, deadline).map(Some)
}

/// The commit of the remote's branch `of`, as last fetched.
pub fn tip(tools: &Tools, dir: &Path, of: &Tracked, deadline: Instant) -> Result<String, String> {
    let rev = format!("{}^{{commit}}", of.reference);
    let args = ["rev-parse", "--verify", "--quiet", &rev];
    let out = git(tools, dir, &args, &[], deadline)?;
    Ok(String::from_utf8_lossy(trim_newline(&out)).into_owned())
}
