//! Where a worktree's commits are published, for removing it: in a merged
//! pull request, or in a base branch on a remote.

use std::path::Path;
use std::time::Instant;

use chasm_catalog::Tools;

use crate::git;

/// How HEAD stands to a pull request's head commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrHead {
    /// HEAD is its head.
    At,
    /// HEAD is below its head: GitHub's "Update branch" put a merge on
    /// top, so its head contains HEAD.
    Below,
    /// HEAD is neither.
    Differs,
}

/// How commit `head` of the repository at `dir` stands to `pr_head`, a
/// pull request's head commit; `None` if git can't tell by `deadline`,
/// as when that commit isn't here.
pub fn pr_head(
    tools: &Tools,
    dir: &Path,
    head: &str,
    pr_head: &str,
    deadline: Instant,
) -> Option<PrHead> {
    if head == pr_head {
        return Some(PrHead::At);
    }
    Some(match is_ancestor(tools, dir, head, pr_head, deadline)? {
        true => PrHead::Below,
        false => PrHead::Differs,
    })
}

/// Whether commit `head` is commit `tip`, or an ancestor of it; `None` if
/// git can't tell by `deadline`, as when `tip` isn't here. Objects
/// missing from a partial clone aren't fetched.
pub fn is_ancestor(
    tools: &Tools,
    dir: &Path,
    head: &str,
    tip: &str,
    deadline: Instant,
) -> Option<bool> {
    let mut cmd = git::command(tools, dir);
    cmd.env("GIT_NO_LAZY_FETCH", "1").args([
        "merge-base",
        "--is-ancestor",
        "--end-of-options",
        head,
        tip,
    ]);
    let out = chasm_catalog::proc::output_by(&mut cmd, deadline).ok()??;
    match out.status.code() {
        Some(0) => Some(true),
        Some(1) => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;
    use std::time::Duration;

    use super::*;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    /// A pull request's head is HEAD, contains it after "Update branch",
    /// differs after a follow-up, or is unknown when it isn't here.
    #[test]
    fn head_stands_to_a_pull_requests_head() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let tools = Tools::inherit();
        let by = Instant::now() + Duration::from_secs(10);
        git(dir, &["init", "-q", "-b", "main"]);
        git(dir, &["commit", "-q", "--allow-empty", "-m", "a"]);
        let a = git(dir, &["rev-parse", "HEAD"]);
        git(dir, &["commit", "-q", "--allow-empty", "-m", "b"]);
        let b = git(dir, &["rev-parse", "HEAD"]);
        let missing = "0123456789abcdef0123456789abcdef01234567";

        assert_eq!(pr_head(&tools, dir, &b, &b, by), Some(PrHead::At));
        assert_eq!(pr_head(&tools, dir, &a, &b, by), Some(PrHead::Below));
        assert_eq!(pr_head(&tools, dir, &b, &a, by), Some(PrHead::Differs));
        assert_eq!(pr_head(&tools, dir, &b, missing, by), None);
    }
}
