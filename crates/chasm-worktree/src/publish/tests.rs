use std::time::Duration;

use super::*;
use crate::testing::{commit, git, head, repo, tools, write};

/// A repository, and an empty bare one it calls `origin`.
fn pair() -> (tempfile::TempDir, tempfile::TempDir) {
    let bare = tempfile::tempdir().unwrap();
    git(bare.path(), &["init", "-q", "--bare", "-b", "main"]);
    let tmp = repo(&[("a.txt", "a\n")]);
    let url = bare.path().to_str().unwrap();
    git(tmp.path(), &["remote", "add", "origin", url]);
    (tmp, bare)
}

fn send(dir: &Path, at: Option<&str>, replace: bool) -> Result<bool, PushError> {
    let head = head(dir);
    let request = Push {
        branch: "main",
        head: &head,
        remote: "origin",
        to: "main",
        at,
        replace,
    };
    push(
        &tools(),
        dir,
        &request,
        Instant::now() + Duration::from_secs(60),
    )
}

fn theirs(bare: &Path) -> String {
    git(bare, &["rev-parse", "refs/heads/main"])
        .trim()
        .to_owned()
}

#[test]
fn the_first_push_makes_the_branch_and_sets_the_upstream() {
    let (tmp, bare) = pair();
    let dir = tmp.path();
    assert_eq!(
        first_remote(&tools(), dir, "main").unwrap().as_deref(),
        Some("origin")
    );
    assert_eq!(send(dir, None, false), Ok(true));
    assert_eq!(theirs(bare.path()), head(dir));
    let upstream = git(dir, &["rev-parse", "--abbrev-ref", "main@{upstream}"]);
    assert_eq!(upstream.trim(), "origin/main");
    let seen = pushed_to(&tools(), dir, "main", None, &head(dir))
        .unwrap()
        .unwrap();
    assert_eq!(
        (seen.remote.as_str(), seen.branch.as_str()),
        ("origin", "main")
    );
    let was = head(dir);
    write(dir, "a.txt", "a2\n");
    commit(dir, "two");
    assert_eq!(send(dir, Some(&was), false), Ok(false));
    assert_eq!(theirs(bare.path()), head(dir));
}

#[test]
fn rewritten_commits_are_replaced_only_when_asked() {
    let (tmp, bare) = pair();
    let dir = tmp.path();
    send(dir, None, false).unwrap();
    let was = head(dir);
    git(dir, &["commit", "-q", "--amend", "-m", "again"]);
    assert_eq!(send(dir, Some(&was), false), Err(PushError::Replaces));
    assert_eq!(theirs(bare.path()), was);
    assert_eq!(send(dir, Some(&was), true), Ok(false));
    assert_eq!(theirs(bare.path()), head(dir));
}

#[test]
fn a_remote_that_moved_is_never_overwritten() {
    let (tmp, bare) = pair();
    let dir = tmp.path();
    send(dir, None, false).unwrap();
    let seen = head(dir);
    let other = tempfile::tempdir().unwrap();
    let url = bare.path().to_str().unwrap();
    git(other.path(), &["clone", "-q", url, "clone"]);
    let clone = other.path().join("clone");
    write(&clone, "theirs.txt", "t\n");
    let new = commit(&clone, "theirs");
    git(&clone, &["push", "-q", "origin", "main"]);
    git(dir, &["commit", "-q", "--amend", "-m", "mine"]);
    // Even once it was fetched: the commit seen counts, not git's record.
    for _ in 0..2 {
        assert_eq!(
            send(dir, Some(&seen), true),
            Err(PushError::Moved(Some(new.clone())))
        );
        assert_eq!(theirs(bare.path()), new);
        assert_eq!(git(dir, &["rev-parse", "origin/main"]).trim(), new);
    }
    // One that should be new, and isn't.
    assert_eq!(send(dir, None, false), Err(PushError::Moved(Some(new))));
}

#[test]
fn a_push_that_got_there_before_is_done() {
    let (tmp, bare) = pair();
    let dir = tmp.path();
    send(dir, None, false).unwrap();
    assert_eq!(send(dir, None, false), Ok(false));
    assert_eq!(theirs(bare.path()), head(dir));
}

#[cfg(unix)]
#[test]
fn a_hook_s_refusal_is_told() {
    use std::os::unix::fs::PermissionsExt;
    let (tmp, bare) = pair();
    let hook = bare.path().join("hooks/pre-receive");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\necho no pushing today >&2\nexit 1\n").unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let Err(PushError::Refused(why)) = send(tmp.path(), None, false) else {
        panic!("it was pushed");
    };
    assert!(why.contains("no pushing today"), "{why}");
}

#[cfg(unix)]
#[test]
fn ssh_is_told_not_to_ask() {
    use std::os::unix::fs::PermissionsExt;
    let (tmp, _bare) = pair();
    let dir = tmp.path();
    let ssh = dir.join("ssh.sh");
    let said = "echo \"$@\" > \"$(dirname \"$0\")/args\"";
    let script =
        format!("#!/bin/sh\n{said}\necho 'x@y: Permission denied (publickey).' >&2\nexit 255\n");
    std::fs::write(&ssh, script).unwrap();
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let command = format!("'{}' -i key", ssh.display());
    git(dir, &["config", "core.sshCommand", &command]);
    git(dir, &["config", "ssh.variant", "ssh"]);
    git(
        dir,
        &["remote", "set-url", "origin", "ssh://nowhere.invalid/x"],
    );
    let e = send(dir, None, false);
    assert!(matches!(e, Err(PushError::SignIn(_))), "{e:?}");
    let args = std::fs::read_to_string(dir.join("args")).unwrap();
    assert!(
        args.contains("-i key") && args.contains("BatchMode=yes"),
        "{args}"
    );
}

#[test]
fn a_branch_is_made_where_head_is_detached() {
    let tmp = repo(&[("a.txt", "a\n")]);
    let dir = tmp.path();
    git(dir, &["checkout", "-q", "--detach"]);
    write(dir, "a.txt", "changed\n");
    let head = head(dir);
    for bad in ["main", "-x", "a..b", "@{-1}", "a b", ""] {
        create_branch(&tools(), dir, bad, &head).unwrap_err();
        assert_eq!(git(dir, &["branch", "--show-current"]), "");
    }
    create_branch(&tools(), dir, "topic/x", &head).unwrap();
    assert_eq!(git(dir, &["branch", "--show-current"]).trim(), "topic/x");
    assert_eq!(git(dir, &["status", "--porcelain"]), " M a.txt\n");
}
