//! A daemon for a unit test, on a channel and home directory of its own.

use std::path::{Path, PathBuf};

use chasm_core::channel::{Channel, ChannelPaths};
use chasm_protocol::ProjectId;
use chasm_run::procs::ChannelGuard;
use tempfile::TempDir;

use crate::Daemon;

/// Starts a daemon. Keep all three: its home directory goes when dropped,
/// and what its channel still runs ends with the guard. `tag` keeps tests
/// of one process apart.
pub(crate) fn start(tag: &str) -> (TempDir, ChannelGuard, Daemon) {
    let home = tempfile::tempdir().unwrap();
    let channel = Channel::parse(&format!("test-{tag}-{}", std::process::id())).unwrap();
    let paths = ChannelPaths::new(channel, home.path(), crate::test_uid());
    let guard = ChannelGuard::new(paths.clone());
    let daemon = Daemon::start(paths).unwrap();
    (home, guard, daemon)
}

/// A configuration whose default profile has a `claude` on its PATH and its
/// config directory, both below `home`, so that its sessions can be prompted
/// whether or not this machine has Claude Code.
pub(crate) fn config_with_claude(home: &Path) -> chasm_config::Config {
    std::fs::create_dir(home.join(".claude")).unwrap();
    let bin = home.join("bin");
    std::fs::create_dir(&bin).unwrap();
    let claude = bin.join("claude");
    std::fs::write(&claude, "#!/bin/sh\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let yaml = format!(
        "profiles:\n  default:\n    env:\n      PATH: {}\n",
        bin.display()
    );
    let parsed = chasm_config::parse(&yaml, "test", home);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    parsed.config.unwrap()
}

/// [`start`], with project `id` in a Git repository of one commit, whose
/// canonical path is returned last.
pub(crate) fn with_repo(
    tag: &str,
    id: &str,
) -> (TempDir, ChannelGuard, Daemon, ProjectId, PathBuf) {
    let (home, guard, daemon) = start(tag);
    // Install a disposable fake `claude` on a configured `default` profile's
    // PATH so unit tests do not depend on a host Claude installation.
    let fake_bin = home.path().join("bin");
    std::fs::create_dir(&fake_bin).unwrap();
    std::fs::create_dir(home.path().join(".claude")).unwrap();
    let fake_claude = fake_bin.join("claude");
    std::fs::write(&fake_claude, "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path_env = match std::env::var("PATH") {
        Ok(p) if !p.is_empty() => format!("{}:{p}", fake_bin.display()),
        _ => fake_bin.display().to_string(),
    };
    let yaml = format!(
        "profiles:\n  default:\n    default: true\n    env:\n      PATH: {:?}\n",
        path_env
    );
    let cfg = chasm_config::parse(&yaml, "stable", home.path())
        .config
        .expect("valid test profile config");
    daemon.shared().settings.set_config(cfg);
    let repo = home.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let st = std::process::Command::new("git")
            .current_dir(&repo)
            .args(args)
            .env("GIT_AUTHOR_NAME", "T")
            .env("GIT_AUTHOR_EMAIL", "t@e")
            .env("GIT_COMMITTER_NAME", "T")
            .env("GIT_COMMITTER_EMAIL", "t@e")
            .status()
            .unwrap();
        assert!(st.success(), "git {args:?} failed");
    };
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("README"), "init\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "init"]);
    let real = chasm_core::os::canonicalize(&repo).unwrap();
    let git_dir = real.join(".git");
    let project = ProjectId(id.into());
    daemon.shared().with_db(|db| {
        db.execute(
            "INSERT INTO projects (project_id, name, root, common_git_dir, kind, created_at) \
             VALUES (?1, 'repo', ?2, ?3, 'git', 1)",
            rusqlite::params![project.0, real.to_string_lossy(), git_dir.to_string_lossy(),],
        )
        .unwrap();
    });
    (home, guard, daemon, project, real)
}
