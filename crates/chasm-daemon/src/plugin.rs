//! The guides chasmd gives the agents it runs: the `chasm` and
//! `chasm-coordinator` skills, [`crate::skill`], which teach an agent the
//! `chasm` command and running work across agents. Each
//! harness takes it as a [`Bundle`] of files chasmd writes to the channel's
//! data directory and names on the agent's command line, so neither the
//! user's agent configuration nor the session's repository holds it:
//!
//! - Claude loads [`CLAUDE`], a plugin, with `--plugin-dir`, as the
//!   `chasm:chasm` and `chasm:chasm-coordinator` skills.
//! - agy loads [`AGY`] with `--add-dir`, which makes it a workspace root
//!   whose `.agents/skills` agy reads.
//! - Pi loads [`PI`] with `--skill`, which loads each skill in the
//!   directory besides the user's own.
//! - Codex loads [`CODEX`]'s `skills` directory as an extra skills root,
//!   which chasm sets over its app-server connection
//!   (`skills/extraRoots/set`), besides the user's own skills.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chasm_run::session_dir::write_atomic;

/// A directory of guide files for one harness.
pub struct Bundle {
    /// The directory, in the channel's data directory.
    pub dir: &'static str,
    /// What the harness calls it, for problems.
    pub what: &'static str,
    /// The directory, relative to [`Bundle::dir`], whose entries are
    /// skills: [`ensure`] removes any it doesn't have.
    skills: &'static str,
    /// The files, by their path in [`Bundle::dir`].
    files: &'static [(&'static str, &'static str)],
}

/// Claude's plugin.
pub const CLAUDE: Bundle = Bundle {
    dir: "claude-plugin",
    what: "the claude plugin",
    skills: "skills",
    files: &[
        (
            ".claude-plugin/plugin.json",
            include_str!("../claude-plugin/.claude-plugin/plugin.json"),
        ),
        ("skills/chasm/SKILL.md", crate::skill::SKILL_MD),
        (
            "skills/chasm-coordinator/SKILL.md",
            crate::skill::COORDINATOR_SKILL_MD,
        ),
    ],
};

/// agy's workspace root holding the skill.
pub const AGY: Bundle = Bundle {
    dir: "agy-guide",
    what: "agy's chasm skill",
    skills: ".agents/skills",
    files: &[
        (".agents/skills/chasm/SKILL.md", crate::skill::SKILL_MD),
        (
            ".agents/skills/chasm-coordinator/SKILL.md",
            crate::skill::COORDINATOR_SKILL_MD,
        ),
    ],
};

/// OpenCode loads ambient instructions and discovers skills by path.
pub const OPENCODE: Bundle = Bundle {
    dir: "opencode-guide",
    what: "OpenCode's chasm skills",
    skills: "skills",
    files: &[
        ("hint.md", crate::skill::HINT),
        ("skills/chasm/SKILL.md", crate::skill::SKILL_MD),
        (
            "skills/chasm-coordinator/SKILL.md",
            crate::skill::COORDINATOR_SKILL_MD,
        ),
    ],
};

/// Pi's directory of skills.
pub const PI: Bundle = Bundle {
    dir: "pi-guide",
    what: "Pi's chasm skill",
    skills: "skills",
    files: &[
        ("skills/chasm/SKILL.md", crate::skill::SKILL_MD),
        (
            "skills/chasm-coordinator/SKILL.md",
            crate::skill::COORDINATOR_SKILL_MD,
        ),
    ],
};

/// Codex's directory of skills.
pub const CODEX: Bundle = Bundle {
    dir: "codex-guide",
    what: "Codex's chasm skill",
    skills: "skills",
    files: &[
        ("skills/chasm/SKILL.md", crate::skill::SKILL_MD),
        (
            "skills/chasm-coordinator/SKILL.md",
            crate::skill::COORDINATOR_SKILL_MD,
        ),
    ],
};

/// The guide bundles of one channel's data directory and why the last
/// agents that asked for them started without. Clones share the
/// problems; another daemon's handle knows nothing of them.
#[derive(Clone, Debug)]
pub struct Plugins {
    data_dir: PathBuf,
    /// Why the last agent that asked for each bundle started without it,
    /// by [`Bundle::dir`].
    problems: Arc<Mutex<BTreeMap<&'static str, String>>>,
}

impl Plugins {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            problems: Arc::default(),
        }
    }

    /// The directory of the texts agents get by file, which they may read
    /// without asking ([`chasm_core::attachments::texts_dir`]). Made if it
    /// isn't there, so an agent started before the first such text takes
    /// it as a directory.
    pub fn texts_dir(&self) -> PathBuf {
        let dir = chasm_core::attachments::texts_dir(&self.data_dir);
        if let Err(e) = chasm_core::os::private_dir().recursive(true).create(&dir) {
            eprintln!("chasmd: cannot make {}: {e}", dir.display());
        }
        dir
    }

    /// Why the last agents that asked for their bundles started without
    /// them, if any did.
    pub fn problem(&self) -> Option<String> {
        let problems = self.problems.lock().unwrap_or_else(|e| e.into_inner());
        (!problems.is_empty()).then(|| problems.values().cloned().collect::<Vec<_>>().join("; "))
    }

    /// `bundle`'s directory, written to the data directory first, as an
    /// argument. An agent whose bundle can't be written starts without
    /// it, and [`Self::problem`] says why until an agent gets that bundle
    /// again.
    pub(crate) fn arg(&self, bundle: &Bundle) -> Option<String> {
        let dir = ensure(bundle, &self.data_dir)
            .map_err(|e| format!("cannot write {}: {e}", bundle.what))
            .and_then(|dir| {
                dir.into_os_string()
                    .into_string()
                    .map_err(|dir| format!("{}'s path {dir:?} is not UTF-8", bundle.what))
            });
        let mut problems = self.problems.lock().unwrap_or_else(|e| e.into_inner());
        match &dir {
            Ok(_) => problems.remove(bundle.dir),
            Err(e) => {
                eprintln!("chasmd: {e}");
                problems.insert(bundle.dir, e.clone())
            }
        };
        dir.ok()
    }
}

/// Makes `bundle`'s directory in `data_dir` hold this chasmd's files,
/// rewriting any that differ and removing skills it doesn't have, and
/// returns its path. Each file is replaced atomically, so an agent
/// starting meanwhile reads a whole file, old or new.
pub fn ensure(bundle: &Bundle, data_dir: &Path) -> io::Result<PathBuf> {
    let root = data_dir.join(bundle.dir);
    for (rel, content) in bundle.files {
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
    for entry in fs::read_dir(root.join(bundle.skills))? {
        let entry = entry?;
        let known = bundle.files.iter().any(|(rel, _)| {
            Path::new(rel).starts_with(Path::new(bundle.skills).join(entry.file_name()))
        });
        if known {
            continue;
        }
        // Another agent starting meanwhile may have removed it first.
        let removed = match entry.file_type() {
            Ok(t) if t.is_dir() => fs::remove_dir_all(entry.path()),
            Ok(_) => fs::remove_file(entry.path()),
            Err(e) => Err(e),
        };
        match removed {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(root)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn ensure_writes_the_plugin_and_repairs_it() {
        let tmp = tempfile::tempdir().unwrap();
        let root = ensure(&CLAUDE, tmp.path()).unwrap();
        assert_eq!(root, tmp.path().join(CLAUDE.dir));
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join(".claude-plugin/plugin.json")).unwrap())
                .unwrap();
        assert_eq!(manifest["name"], "chasm");
        let skill = root.join("skills/chasm/SKILL.md");
        let text = fs::read_to_string(&skill).unwrap();
        assert!(
            text.starts_with("---\nname: chasm\ndescription: "),
            "{text}"
        );
        assert!(text.contains("chasm terminal create"));
        assert!(text.contains("chasm agent send"));
        let coord = fs::read_to_string(root.join("skills/chasm-coordinator/SKILL.md")).unwrap();
        assert!(coord.starts_with("---\nname: chasm-coordinator\ndescription: "));
        let (header, guide) = coord.split_once("\n---\n\n").unwrap();
        assert!(header.contains("automatic reports"));
        assert_eq!(guide, crate::skill::COORDINATOR);
        assert!(guide.contains("chasm skill merge"));
        assert!(guide.contains("chasm worktree merge --keep"));
        assert!(!guide.contains("chasm agent wait"));
        assert!(!guide.contains("--wait"));

        // An unchanged file is left alone; a changed one is put back, and a
        // skill chasm doesn't ship is removed.
        use std::os::unix::fs::MetadataExt;
        let ino = fs::metadata(&skill).unwrap().ino();
        ensure(&CLAUDE, tmp.path()).unwrap();
        assert_eq!(fs::metadata(&skill).unwrap().ino(), ino);
        fs::write(&skill, "edited").unwrap();
        let stale = root.join("skills/old");
        fs::create_dir(&stale).unwrap();
        fs::write(stale.join("SKILL.md"), "old").unwrap();
        ensure(&CLAUDE, tmp.path()).unwrap();
        assert_eq!(fs::read_to_string(&skill).unwrap(), text);
        assert!(!stale.exists());

        // Something else in the way is an error.
        let blocked = tempfile::tempdir().unwrap();
        fs::write(blocked.path().join(CLAUDE.dir), "").unwrap();
        assert!(ensure(&CLAUDE, blocked.path()).is_err());
    }

    #[test]
    fn each_bundles_problem_stands_until_that_bundle_is_written() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join(AGY.dir), "").unwrap();
        let plugins = Plugins::new(tmp.path().to_owned());
        let other = Plugins::new(tmp.path().to_owned());
        assert_eq!(plugins.arg(&AGY), None);
        assert!(plugins.arg(&CLAUDE).is_some());
        assert!(
            plugins
                .problem()
                .is_some_and(|p| p.starts_with("cannot write agy's chasm skill"))
        );
        // Another daemon's problems are its own.
        assert_eq!(other.problem(), None);
        fs::remove_file(tmp.path().join(AGY.dir)).unwrap();
        assert!(plugins.arg(&AGY).is_some());
        assert_eq!(plugins.problem(), None);
    }

    #[test]
    fn agys_bundle_is_a_workspace_with_the_skill() {
        let tmp = tempfile::tempdir().unwrap();
        let root = ensure(&AGY, tmp.path()).unwrap();
        assert_eq!(root, tmp.path().join(AGY.dir));
        assert_eq!(
            fs::read_to_string(root.join(".agents/skills/chasm/SKILL.md")).unwrap(),
            crate::skill::SKILL_MD
        );
        let stale = root.join(".agents/skills/old");
        fs::create_dir(&stale).unwrap();
        ensure(&AGY, tmp.path()).unwrap();
        assert!(!stale.exists());
        // The bundles don't share a directory.
        assert_ne!(ensure(&CLAUDE, tmp.path()).unwrap(), root);
        assert_ne!(ensure(&PI, tmp.path()).unwrap(), root);
    }

    #[test]
    fn pis_bundle_is_a_directory_of_skills() {
        let tmp = tempfile::tempdir().unwrap();
        let root = ensure(&PI, tmp.path()).unwrap();
        assert_eq!(root, tmp.path().join(PI.dir));
        assert_eq!(
            fs::read_to_string(root.join("skills/chasm/SKILL.md")).unwrap(),
            crate::skill::SKILL_MD
        );
        // Pi reads a directory's top-level markdown as skills too, so the
        // bundle has only the skill's own directory there.
        let top: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(top, ["skills"]);
    }
}
