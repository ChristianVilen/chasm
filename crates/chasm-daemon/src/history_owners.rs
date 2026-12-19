//! Whose History is whose: the directories each profile's Claude, Pi and
//! Codex sessions are listed from, and the profile of each indexed
//! session.
//!
//! With profiles, only their directories are listed, a session being the
//! profile's whose directory lists its transcript, the first profile's of
//! a directory two name. agy and OpenCode each share a store:
//! one chasm ran is its chasm session's profile's, while that profile is
//! configured; else that of the profile with that harness on whose roots hold its
//! directory most closely; else, roots of two such profiles holding it as
//! closely or none holding it, the default profile's if enabled there.
//! Without profiles, every session is the implicit profile's.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use chasm_config::Config;
use chasm_history::index::Owned;
use chasm_history::{Harness, Store};
use rusqlite::Connection;

use crate::profile::{canonical, closest};

/// What [`Owners::owner`] reads, taken once a sync.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Owners {
    /// The directories sessions are listed from, with their profiles.
    pub(crate) stores: Vec<Store>,
    shared: HashMap<Harness, SharedStore>,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct SharedStore {
    runs: HashMap<String, String>,
    roots: Vec<(PathBuf, String)>,
    default: Option<String>,
}

impl Owners {
    /// The owners `config` gives, the shared-store sessions chasm ran read from
    /// `db`; sessions under each directory runs reported too without
    /// profiles (`claude`).
    pub(crate) fn of(db: &Connection, config: &Config, claude: Vec<PathBuf>) -> Self {
        let shared = [Harness::Agy, Harness::OpenCode];
        let Some(profiles) = &config.profiles else {
            let implicit = chasm_config::IMPLICIT_PROFILE;
            let mut stores: Vec<Store> = (claude.into_iter())
                .map(|root| Store::new(Harness::Claude, root, implicit))
                .collect();
            stores.extend(
                chasm_history::adapters::env_stores()
                    .into_iter()
                    .filter(|s| s.harness != Harness::Claude),
            );
            return Self {
                stores,
                shared: shared
                    .map(|h| {
                        (
                            h,
                            SharedStore {
                                default: Some(implicit.to_owned()),
                                ..Default::default()
                            },
                        )
                    })
                    .into(),
            };
        };
        let mut stores = Vec::new();
        for p in profiles {
            let dirs = [
                (Harness::Claude, Some(&p.claude_dir)),
                (Harness::Pi, Some(&p.pi_dir)),
                (Harness::Codex, p.codex.then_some(&p.codex_dir)),
            ];
            for (harness, dir) in dirs.into_iter().filter_map(|(h, d)| Some((h, d?))) {
                stores.push(Store::new(harness, canonical(dir), &p.id));
            }
        }
        let shared = shared
            .map(|h| {
                let enabled =
                    |p: &chasm_config::Profile| if h == Harness::Agy { p.agy } else { p.opencode };
                let runs = runs(db, h)
                    .unwrap_or_else(|e| {
                        eprintln!(
                            "chasmd: cannot read the {} sessions chasm ran: {e}",
                            h.as_str()
                        );
                        HashMap::new()
                    })
                    .into_iter()
                    .filter(|(_, profile)| profiles.iter().any(|p| p.id == *profile))
                    .collect();
                let roots = profiles
                    .iter()
                    .filter(|p| enabled(p))
                    .flat_map(|p| p.roots.iter().map(|r| (canonical(r), p.id.clone())))
                    .collect();
                let default = chasm_config::default_profile(profiles)
                    .filter(|p| enabled(p))
                    .map(|p| p.id.clone());
                (
                    h,
                    SharedStore {
                        runs,
                        roots,
                        default,
                    },
                )
            })
            .into();
        Self { stores, shared }
    }

    /// The profile whose session `session` is, if any is.
    pub(crate) fn owner(&self, session: &Owned<'_>) -> Option<String> {
        let Some(store) = self.shared.get(&session.harness) else {
            return chasm_history::adapters::owner(&self.stores, session.harness, session.path)
                .map(str::to_owned);
        };
        if let Some(profile) = store.runs.get(session.native_id) {
            return Some(profile.clone());
        }
        let by_roots = match session.cwd {
            "" => None,
            cwd => closest(&store.roots, Path::new(cwd)),
        };
        match by_roots {
            Some(Some(profile)) => Some(profile.to_owned()),
            _ => store.default.clone(),
        }
    }
}

/// Each session of this harness chasm ran, with its chasm session's profile.
fn runs(db: &Connection, harness: Harness) -> rusqlite::Result<HashMap<String, String>> {
    let mut stmt = db.prepare_cached(
        "SELECT p.provider_session_id, s.profile_id \
         FROM provider_sessions p JOIN sessions s ON s.session_id = p.session_id \
         WHERE s.harness = ?1",
    )?;
    let rows = stmt.query_map([harness.as_str()], |r| Ok((r.get(0)?, r.get(1)?)))?;
    rows.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::tests::profile;

    /// Each profile's transcripts are its own, wherever its directories
    /// are, the first profile's of a directory two name; agy's are the
    /// profile's that ran them, else its roots', else the default
    /// profile's, as long as agy is on there.
    #[test]
    fn each_session_is_the_profile_s_that_keeps_or_ran_it() {
        let tmp = tempfile::tempdir().unwrap();
        let base = chasm_core::os::canonicalize(tmp.path()).unwrap();
        let mut work = profile("work", &base, true);
        work.roots = vec![base.join("work")];
        let mut personal = profile("personal", &base, true);
        personal.roots = vec![base.join("code")];
        personal.default = true;
        personal.codex_dir = work.codex_dir.clone();
        let mut config = Config {
            profiles: Some(vec![work, personal]),
            ..Config::default()
        };
        let db = crate::db::open(&base.join(crate::db::DB_FILE)).unwrap();
        for (session, profile, native) in [("s1", "work", "ran"), ("s2", "gone", "lost")] {
            db.execute(
                "INSERT INTO sessions (session_id, profile_id, cwd, current_run, created_at, \
                 harness) VALUES (?1, ?2, '/w', NULL, 0, 'agy')",
                [session, profile],
            )
            .unwrap();
            db.execute(
                "INSERT INTO provider_sessions VALUES (?1, ?2)",
                [native, session],
            )
            .unwrap();
        }
        let owners = Owners::of(&db, &config, Vec::new());
        let owner = |owners: &Owners, harness, native_id, path: PathBuf, cwd: &str| {
            owners.owner(&Owned {
                harness,
                native_id,
                path: &path,
                cwd,
            })
        };
        let claude = |id: &str| base.join(format!(".claude-{id}/projects/-x/s.jsonl"));
        assert_eq!(
            owner(&owners, Harness::Claude, "c", claude("work"), "/elsewhere").as_deref(),
            Some("work")
        );
        assert_eq!(
            owner(&owners, Harness::Claude, "c", claude("personal"), "").as_deref(),
            Some("personal")
        );
        assert_eq!(
            owner(
                &owners,
                Harness::Claude,
                "c",
                base.join(".claude/projects/x.jsonl"),
                ""
            ),
            None
        );
        let codex = |dir: &str| base.join(dir).join("archived_sessions/rollout-x.jsonl");
        assert_eq!(
            owner(&owners, Harness::Codex, "x", codex(".codex-work"), "").as_deref(),
            Some("work")
        );
        assert_eq!(
            owner(&owners, Harness::Codex, "x", codex(".codex-personal"), ""),
            None
        );

        let agy = |owners: &Owners, native, cwd: &Path| {
            owner(
                owners,
                Harness::Agy,
                native,
                base.join("agy/x.pb"),
                cwd.to_str().unwrap(),
            )
        };
        let work_dir = base.join("work/app");
        assert_eq!(
            owner(
                &owners,
                Harness::OpenCode,
                "ses_demo",
                base.join("opencode.db"),
                work_dir.to_str().unwrap()
            )
            .as_deref(),
            Some("work")
        );
        assert_eq!(agy(&owners, "ran", &base).as_deref(), Some("work"));
        assert_eq!(agy(&owners, "own", &work_dir).as_deref(), Some("work"));
        assert_eq!(agy(&owners, "lost", &base).as_deref(), Some("personal"));
        assert_eq!(agy(&owners, "own", &base).as_deref(), Some("personal"));
        let profiles = config.profiles.as_mut().unwrap();
        profiles[0].agy = false;
        profiles[1].agy = false;
        let off = Owners::of(&db, &config, Vec::new());
        assert_eq!(agy(&off, "own", &work_dir), None);
        assert_eq!(agy(&off, "own", &base), None);

        // A shared Codex directory is the next profile's where Codex is off.
        config.profiles.as_mut().unwrap()[0].codex = false;
        let off = Owners::of(&db, &config, Vec::new());
        assert_eq!(
            owner(&off, Harness::Codex, "x", codex(".codex-work"), "").as_deref(),
            Some("personal")
        );

        // Without profiles, every session is the implicit profile's.
        let implicit = Owners::of(&db, &Config::default(), vec![base.join("claude")]);
        assert_eq!(
            owner(
                &implicit,
                Harness::Claude,
                "c",
                base.join("claude/projects/-x/s.jsonl"),
                ""
            )
            .as_deref(),
            Some(chasm_config::IMPLICIT_PROFILE)
        );
        assert_eq!(
            agy(&implicit, "own", &base).as_deref(),
            Some(chasm_config::IMPLICIT_PROFILE)
        );
    }
}
