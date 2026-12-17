//! A disposable sandbox: a temp dir whose path contains a space, and tools
//! whose environment is built from scratch so the user's git
//! configuration and multiplexer never leak in.

#![allow(dead_code)]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use chasm_catalog::Tools;
use tempfile::TempDir;

pub struct Sandbox {
    pub dir: TempDir,
    pub tools: Tools,
}

impl Sandbox {
    pub fn new() -> Self {
        let dir = tempfile::Builder::new()
            .prefix("chasm cat ")
            .tempdir()
            .unwrap();
        let root = dir.path();
        for sub in [
            "bin",
            "home",
            "xdg/config",
            "xdg/state",
            "xdg/data",
            "xdg/cache",
        ] {
            std::fs::create_dir_all(root.join(sub)).unwrap();
        }
        let mut path = OsString::from(root.join("bin"));
        if let Some(parent) = std::env::var_os("PATH") {
            path.push(":");
            path.push(parent);
        }
        let mut env: Vec<(OsString, OsString)> = vec![
            ("PATH".into(), path),
            ("HOME".into(), root.join("home").into()),
            ("XDG_CONFIG_HOME".into(), root.join("xdg/config").into()),
            ("XDG_STATE_HOME".into(), root.join("xdg/state").into()),
            ("XDG_DATA_HOME".into(), root.join("xdg/data").into()),
            ("XDG_CACHE_HOME".into(), root.join("xdg/cache").into()),
            ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
            ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
            ("GIT_AUTHOR_NAME".into(), "chasm test".into()),
            ("GIT_AUTHOR_EMAIL".into(), "test@example.invalid".into()),
            ("GIT_COMMITTER_NAME".into(), "chasm test".into()),
            ("GIT_COMMITTER_EMAIL".into(), "test@example.invalid".into()),
        ];
        if let Some(tmp) = std::env::var_os("TMPDIR") {
            env.push(("TMPDIR".into(), tmp));
        }
        let tools = Tools {
            git: "git".into(),
            env,
            lease: None,
            worktree: Default::default(),
        };
        Self { dir, tools }
    }

    pub fn path(&self, rel: &str) -> PathBuf {
        self.dir.path().join(rel)
    }

    /// Runs git in `cwd` with the sandbox environment and returns stdout.
    pub fn git(&self, cwd: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .env_clear()
            .envs(self.tools.env.iter().cloned())
            .current_dir(cwd)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    /// A repository at `repo` with one commit on `main`.
    pub fn repo(&self) -> PathBuf {
        let repo = self.path("repo");
        std::fs::create_dir(&repo).unwrap();
        self.git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("README"), "fixture\n").unwrap();
        self.git(&repo, &["add", "README"]);
        self.git(&repo, &["commit", "-q", "-m", "init"]);
        repo
    }

    /// Writes an executable shell script into the sandbox `bin/`.
    pub fn script(&self, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = self.path("bin").join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }
}
