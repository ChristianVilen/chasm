//! The Claude plugin chasmd gives the agents it runs: the `chasm:terminal`
//! skill, which teaches an agent `chasm terminal`. It is built into chasmd and
//! written to [`DIR`] in the channel's data directory, which each agent run
//! loads with `--plugin-dir`, so neither the user's Claude configuration nor
//! the session's repository holds it.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chasm_run::session_dir::write_atomic;

/// The plugin's directory, in the channel's data directory.
pub const DIR: &str = "claude-plugin";

/// The plugin's files, by their path in [`DIR`].
const FILES: &[(&str, &str)] = &[
    (
        ".claude-plugin/plugin.json",
        include_str!("../claude-plugin/.claude-plugin/plugin.json"),
    ),
    (
        "skills/terminal/SKILL.md",
        include_str!("../claude-plugin/skills/terminal/SKILL.md"),
    ),
];

/// Why the last agent that asked for the plugin started without it.
static PROBLEM: Mutex<Option<String>> = Mutex::new(None);

/// Why the last agent that asked for the plugin started without it, if it
/// did.
pub fn problem() -> Option<String> {
    PROBLEM.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Records whether the plugin given to an agent just now was written.
pub(crate) fn note(problem: Option<String>) {
    *PROBLEM.lock().unwrap_or_else(|e| e.into_inner()) = problem;
}

/// Makes [`DIR`] in `data_dir` hold this chasmd's plugin files, rewriting
/// any that differ and removing skills it doesn't have, and returns its
/// path. Each file is replaced atomically, so an agent starting meanwhile
/// reads a whole file, old or new.
pub fn ensure(data_dir: &Path) -> io::Result<PathBuf> {
    let root = data_dir.join(DIR);
    for (rel, content) in FILES {
        let path = root.join(rel);
        if fs::read(&path).is_ok_and(|old| old == content.as_bytes()) {
            continue;
        }
        let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str()))
        else {
            unreachable!("{rel} names a file in a directory");
        };
        fs::create_dir_all(dir)?;
        write_atomic(dir, name, content.as_bytes())?;
    }
    for entry in fs::read_dir(root.join("skills"))? {
        let entry = entry?;
        let known = FILES.iter().any(|(rel, _)| {
            Path::new(rel).starts_with(Path::new("skills").join(entry.file_name()))
        });
        if !known {
            match entry.file_type()?.is_dir() {
                true => fs::remove_dir_all(entry.path())?,
                false => fs::remove_file(entry.path())?,
            }
        }
    }
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ensure_writes_the_plugin_and_repairs_it() {
        let tmp = tempfile::tempdir().unwrap();
        let root = ensure(tmp.path()).unwrap();
        assert_eq!(root, tmp.path().join(DIR));
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join(".claude-plugin/plugin.json")).unwrap())
                .unwrap();
        assert_eq!(manifest["name"], "chasm");
        let skill = root.join("skills/terminal/SKILL.md");
        let text = fs::read_to_string(&skill).unwrap();
        assert!(
            text.starts_with("---\nname: terminal\ndescription: "),
            "{text}"
        );
        assert!(text.contains("chasm terminal create"));

        // An unchanged file is left alone; a changed one is put back, and a
        // skill chasm doesn't ship is removed.
        use std::os::unix::fs::MetadataExt;
        let ino = fs::metadata(&skill).unwrap().ino();
        ensure(tmp.path()).unwrap();
        assert_eq!(fs::metadata(&skill).unwrap().ino(), ino);
        fs::write(&skill, "edited").unwrap();
        let stale = root.join("skills/old");
        fs::create_dir(&stale).unwrap();
        fs::write(stale.join("SKILL.md"), "old").unwrap();
        ensure(tmp.path()).unwrap();
        assert_eq!(fs::read_to_string(&skill).unwrap(), text);
        assert!(!stale.exists());

        // Something else in the way is an error.
        let blocked = tempfile::tempdir().unwrap();
        fs::write(blocked.path().join(DIR), "").unwrap();
        assert!(ensure(blocked.path()).is_err());
    }
}
