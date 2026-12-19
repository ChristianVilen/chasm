//! What the agents named the sessions chasmd lists before their actors
//! load, which read the same from the agents' files as they run
//! ([`crate::harness::Observer`]). Each store is read once, when the first
//! session that needs it is listed: Claude's and Pi's names as the history
//! index last read them from their transcripts, and Codex's and agy's from
//! where the session profile keeps them.

use std::collections::HashMap;
use std::path::PathBuf;

use chasm_config::Config;
use chasm_model::Harness;

use crate::profile::Profile;

/// Names by provider session.
type Names = HashMap<String, String>;

pub(super) struct AgentTitles<'a> {
    /// The history index.
    index: PathBuf,
    config: &'a Config,
    /// Claude's and Pi's, by harness.
    indexed: HashMap<Harness, Names>,
    /// Codex's and agy's, by harness and profile.
    profiled: HashMap<(Harness, String), Names>,
}

impl<'a> AgentTitles<'a> {
    pub(super) fn new(index: PathBuf, config: &'a Config) -> Self {
        Self {
            index,
            config,
            indexed: HashMap::new(),
            profiled: HashMap::new(),
        }
    }

    /// The name `harness` gave provider session `provider` of a session
    /// of `profile`, if it gave one.
    pub(super) fn get(
        &mut self,
        harness: Harness,
        profile: &str,
        provider: &str,
    ) -> Option<String> {
        let names = match harness {
            Harness::OpenCode => return None,
            Harness::Claude | Harness::Pi => {
                let index = &self.index;
                self.indexed.entry(harness).or_insert_with(|| {
                    chasm_history::index::Searcher::open(index)
                        .and_then(|s| s.named_titles(harness))
                        .unwrap_or_default()
                })
            }
            Harness::Codex | Harness::Agy => {
                let config = self.config;
                (self.profiled)
                    .entry((harness, profile.to_owned()))
                    .or_insert_with(|| {
                        Profile::resolve(config, profile)
                            .map(|p| profiled(harness, &p))
                            .unwrap_or_default()
                    })
            }
        };
        names.get(provider).cloned()
    }
}

/// The names Codex or agy keep where `profile` points them.
fn profiled(harness: Harness, profile: &Profile) -> Names {
    let env = profile.harness_env();
    match harness {
        Harness::Codex => {
            crate::harness::codex::thread_names(&crate::harness::codex::session_index(&env))
        }
        Harness::Agy => crate::import::agy::store(&env)
            .and_then(|root| chasm_history::agy::metadata(&root, None))
            .unwrap_or_default()
            .into_iter()
            .filter_map(|m| Some((m.native_id, m.title?)))
            .collect(),
        Harness::Claude | Harness::Pi | Harness::OpenCode => Names::new(),
    }
}
