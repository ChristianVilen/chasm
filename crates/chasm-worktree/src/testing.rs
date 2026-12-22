//! What the tests of git's writes share.

use std::fs;
use std::path::Path;

use chasm_catalog::Tools;

pub(crate) fn tools() -> Tools {
    Tools {
        git: "git".into(),
        env: vec![
            ("PATH".into(), std::env::var_os("PATH").unwrap_or_default()),
            ("HOME".into(), "/nonexistent".into()),
            ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
            ("GIT_AUTHOR_NAME".into(), "t".into()),
            ("GIT_AUTHOR_EMAIL".into(), "t@t".into()),
            ("GIT_COMMITTER_NAME".into(), "t".into()),
            ("GIT_COMMITTER_EMAIL".into(), "t@t".into()),
        ],
        lease: None,
        worktree: Default::default(),
    }
}

pub(crate) fn git(dir: &Path, args: &[&str]) -> String {
    let out = tools()
        .command(Path::new("git"))
        .current_dir(dir)
        .args(["-c", "protocol.file.allow=always"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

pub(crate) fn head(dir: &Path) -> String {
    git(dir, &["rev-parse", "HEAD"]).trim().to_owned()
}

pub(crate) fn write(dir: &Path, path: &str, bytes: impl AsRef<[u8]>) {
    let path = dir.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

pub(crate) fn read(dir: &Path, path: &str) -> Option<String> {
    fs::read_to_string(dir.join(path)).ok()
}

pub(crate) fn commit(dir: &Path, message: &str) -> String {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", message]);
    head(dir)
}

/// A repository on `main` with these files in its one commit.
pub(crate) fn repo(files: &[(&str, &str)]) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    git(tmp.path(), &["init", "-q", "-b", "main"]);
    for (path, text) in files {
        write(tmp.path(), path, text);
    }
    commit(tmp.path(), "one");
    tmp
}

/// The files, their modes and the index, to compare.
pub(crate) fn snapshot(dir: &Path) -> Vec<String> {
    let mut out = vec![
        git(dir, &["ls-files", "--stage"]),
        git(dir, &["status", "--porcelain=v2", "--untracked-files=all"]),
    ];
    let mut dirs = vec![dir.to_owned()];
    while let Some(at) = dirs.pop() {
        for entry in fs::read_dir(&at).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if entry.file_name() == ".git" {
                continue;
            }
            let meta = path.symlink_metadata().unwrap();
            let what = if meta.is_symlink() {
                format!("{:?}", fs::read_link(&path).unwrap())
            } else if meta.is_dir() {
                dirs.push(path);
                continue;
            } else {
                #[cfg(unix)]
                let mode = std::os::unix::fs::MetadataExt::mode(&meta);
                #[cfg(not(unix))]
                let mode = 0;
                format!("{mode:o} {:?}", fs::read(&path).unwrap())
            };
            out.push(format!("{} {what}", path.display()));
        }
    }
    out[2..].sort();
    out
}
