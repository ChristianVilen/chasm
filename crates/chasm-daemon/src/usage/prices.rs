//! What models cost at API prices, for agents that don't say what a call
//! cost.
//!
//! The prices are those of <https://models.dev> (MIT), which lists them by
//! provider and model ID. chasmd has a copy ([`SHIPPED`], written by
//! `scripts/update-model-prices`), and fetches the list again at most once
//! in [`FRESH`], when the usage page asks for a report. The request says
//! nothing about the user, and nothing waits for it: one that fails leaves
//! the prices as they were.
//!
//! A model is looked up by its exact ID, so one that isn't listed has no
//! price. One listed at 0 is free.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use chasm_model::{Harness, canonical_model_id};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const URL: &str = "https://models.dev/api.json";
const SHIPPED: &str = include_str!("prices.json");
/// The list as last fetched, in the data directory.
const FILE: &str = "model-prices.json";
/// How long a fetched list is good for.
const FRESH: Duration = Duration::from_secs(24 * 3600);
/// The least time between two tries.
const RETRY: Duration = Duration::from_secs(3600);
/// Far above the list's size.
const MAX_BYTES: u64 = 64 << 20;

/// What a cache write kept for an hour costs, by one kept for minutes: Claude
/// charges 2 and 1.25 times the input for them, and the list has the latter.
const HOUR_WRITE: f64 = 1.6;

/// The list, as far as it is used. Its other providers resell these models.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct List {
    #[serde(default)]
    anthropic: Provider,
    #[serde(default)]
    openai: Provider,
    #[serde(default)]
    google: Provider,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Provider {
    #[serde(default, deserialize_with = "priced")]
    models: BTreeMap<String, Model>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Model {
    cost: Cost,
    #[serde(default)]
    experimental: Experimental,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Experimental {
    #[serde(default)]
    modes: Modes,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Modes {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fast: Option<Mode>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Mode {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cost: Option<Cost>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Cost {
    #[serde(flatten)]
    base: Rates,
    /// The prices of a call whose whole input is over a size.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tiers: Vec<Tier>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Tier {
    #[serde(flatten)]
    rates: Rates,
    tier: Over,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Over {
    size: u64,
}

/// Dollars for a million tokens.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct Rates {
    input: f64,
    output: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cache_read: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cache_write: Option<f64>,
}

/// The models that have a price: one listed in a way this build doesn't know
/// has none.
fn priced<'de, D: serde::Deserializer<'de>>(d: D) -> Result<BTreeMap<String, Model>, D::Error> {
    let models = BTreeMap::<String, Value>::deserialize(d)?;
    Ok((models.into_iter())
        .filter_map(|(id, model)| Some((id, serde_json::from_value::<Model>(model).ok()?)))
        .collect())
}

/// Tokens to be priced.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Tokens {
    pub input: u64,
    pub cache_read: u64,
    /// `cache_write_1h` included.
    pub cache_write: u64,
    pub cache_write_1h: u64,
    pub output: u64,
    /// The provider served them faster, at a price of its own.
    pub fast: bool,
    /// The size of their call, which decides on its price, or one that
    /// stands for those of several calls ([`Prices::sizes`]).
    pub context: Option<u64>,
}

#[derive(Clone, Debug)]
pub(super) struct Prices(List);

impl Prices {
    pub fn shipped() -> Self {
        Self::read(SHIPPED.as_bytes()).expect("the shipped prices read")
    }

    /// The prices in `json`, unless a provider has none, which no list is
    /// without.
    pub(super) fn read(json: &[u8]) -> Option<Self> {
        let list: List = serde_json::from_slice(json).ok()?;
        [&list.anthropic, &list.openai, &list.google]
            .iter()
            .all(|p| !p.models.is_empty())
            .then_some(Self(list))
    }

    /// `newer`, with the models it no longer lists.
    fn updated(mut self, newer: Self) -> Self {
        (self.0.anthropic.models).extend(newer.0.anthropic.models);
        self.0.openai.models.extend(newer.0.openai.models);
        self.0.google.models.extend(newer.0.google.models);
        self
    }

    fn find(&self, harness: Harness, model: &str) -> Option<&Model> {
        let id = canonical_model_id(model);
        let id = id.split('[').next()?;
        let (provider, id) = match harness {
            Harness::Claude => (&self.0.anthropic, id),
            Harness::Codex => (&self.0.openai, id),
            Harness::Agy => {
                let id = chasm_agy::models::without_level(id);
                // It serves Claude's models too.
                return (self.0.google.models.get(id)).or_else(|| self.0.anthropic.models.get(id));
            }
            Harness::Pi | Harness::OpenCode => match id.split_once('/') {
                Some(("openai", id)) => (&self.0.openai, id),
                Some(("google", id)) => (&self.0.google, id),
                Some(_) => return None,
                // Its canonical ID leaves `anthropic/` out.
                None => (&self.0.anthropic, id),
            },
        };
        provider.models.get(id)
    }

    /// The sizes of a call's input over which some model has another price.
    pub fn sizes(&self) -> BTreeSet<u64> {
        [&self.0.anthropic, &self.0.openai, &self.0.google]
            .into_iter()
            .flat_map(|p| p.models.values())
            .flat_map(|m| {
                let fast = m.experimental.modes.fast.as_ref();
                [Some(&m.cost), fast.and_then(|f| f.cost.as_ref())]
            })
            .flatten()
            .flat_map(|cost| cost.tiers.iter().map(|t| t.tier.size))
            .collect()
    }

    /// What `tokens` of `harness`'s `model` cost, in dollars; `None` if any
    /// of their prices isn't known.
    pub fn cost(&self, harness: Harness, model: &str, tokens: &Tokens) -> Option<f64> {
        let model = self.find(harness, model)?;
        let cost = match tokens.fast {
            true => model.experimental.modes.fast.as_ref()?.cost.as_ref()?,
            false => &model.cost,
        };
        let whole = tokens.input + tokens.cache_read + tokens.cache_write;
        let context = tokens.context.unwrap_or(whole);
        let over = (cost.tiers.iter())
            .filter(|t| context > t.tier.size)
            .max_by_key(|t| t.tier.size);
        let rates = match over {
            None => &cost.base,
            Some(tier) if tokens.context.is_some() => &tier.rates,
            // Whether any of the calls was over it can't be told.
            Some(_) => return None,
        };
        // The list may leave out what a free model's cache costs.
        if rates.input == 0. && rates.output == 0. {
            return Some(0.);
        }
        let part = |tokens: u64, rate: Option<f64>| match tokens {
            0 => Some(0.),
            n => Some(n as f64 * rate?),
        };
        let short = tokens.cache_write - tokens.cache_write_1h.min(tokens.cache_write);
        let sum = part(tokens.input, Some(rates.input))?
            + part(tokens.output, Some(rates.output))?
            + part(tokens.cache_read, rates.cache_read)?
            + part(short, rates.cache_write)?
            + part(
                tokens.cache_write - short,
                rates.cache_write.map(|r| r * HOUR_WRITE),
            )?;
        Some(sum / 1e6)
    }
}

/// The prices in use, kept up to date.
pub(super) struct Book {
    path: PathBuf,
    prices: Arc<Mutex<Arc<Prices>>>,
    fetching: Arc<AtomicBool>,
    tried: Option<Instant>,
}

impl Book {
    pub fn open(data_dir: &Path) -> Self {
        let path = data_dir.join(FILE);
        let shipped = Prices::shipped();
        let prices = match std::fs::read(&path).ok().and_then(|j| Prices::read(&j)) {
            Some(fetched) => shipped.updated(fetched),
            None => shipped,
        };
        Self {
            path,
            prices: Arc::new(Mutex::new(Arc::new(prices))),
            fetching: Arc::default(),
            tried: None,
        }
    }

    pub fn prices(&self) -> Arc<Prices> {
        self.prices.lock().unwrap().clone()
    }

    /// Where the prices in use are.
    pub fn shared(&self) -> Arc<Mutex<Arc<Prices>>> {
        self.prices.clone()
    }

    /// Has the list fetched by a thread of its own if it is due.
    pub fn refresh(&mut self, fetch: impl FnOnce() -> Result<Vec<u8>, String> + Send + 'static) {
        let fresh = (std::fs::metadata(&self.path).and_then(|m| m.modified())).is_ok_and(|at| {
            SystemTime::now()
                .duration_since(at)
                .is_ok_and(|a| a < FRESH)
        });
        if fresh
            || self.tried.is_some_and(|at| at.elapsed() < RETRY)
            || self.fetching.swap(true, Ordering::AcqRel)
        {
            return;
        }
        self.tried = Some(Instant::now());
        let (path, prices, fetching) = (
            self.path.clone(),
            self.prices.clone(),
            self.fetching.clone(),
        );
        let spawned = thread::Builder::new()
            .name("model-prices".into())
            .spawn(move || {
                crate::history::lower_priority();
                match fetch().and_then(|json| {
                    let fetched = Prices::read(&json).ok_or("it isn't a list of prices")?;
                    write(&path, &fetched.0).map_err(|e| e.to_string())?;
                    Ok(fetched)
                }) {
                    Ok(fetched) => {
                        *prices.lock().unwrap() = Arc::new(Prices::shipped().updated(fetched));
                    }
                    Err(e) => eprintln!("chasmd: cannot fetch models' prices: {e}"),
                }
                fetching.store(false, Ordering::Release);
            });
        if spawned.is_err() {
            self.fetching.store(false, Ordering::Release);
        }
    }
}

fn write(path: &Path, list: &List) -> std::io::Result<()> {
    let dir = path.parent().expect("it is in the data directory");
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(&serde_json::to_vec(list)?)?;
    file.persist(path)?;
    Ok(())
}

// ring builds with no more than a C compiler.
#[allow(deprecated)]
pub(super) fn fetch() -> Result<Vec<u8>, String> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls = ureq::tls::TlsConfig::builder()
        .unversioned_rustls_crypto_provider(provider)
        .build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(tls)
        .https_only(true)
        .user_agent("chasm")
        .timeout_global(Some(Duration::from_secs(120)))
        .build()
        .into();
    let mut response = agent.get(URL).call().map_err(|e| e.to_string())?;
    (response.body_mut().with_config().limit(MAX_BYTES))
        .read_to_vec()
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(cost: Option<f64>, expected: f64) {
        let cost = cost.unwrap();
        assert!((cost - expected).abs() < 1e-9, "{cost} is not {expected}");
    }

    fn list(input: f64) -> String {
        format!(
            r#"{{"anthropic": {{"name": "x", "models": {{
                 "a": {{"cost": {{"input": {input}, "output": 10, "cache_read": 1, "cache_write": 5,
                        "tiers": [{{"input": 8, "output": 20, "tier": {{"type": "context", "size": 100}}}}]}},
                        "experimental": {{"modes": {{"fast": {{"cost": {{"input": 40, "output": 100}}}},
                                                     "pro": {{"provider": {{}}}}}}}}}},
                 "free": {{"cost": {{"input": 0, "output": 0}}}},
                 "claude-c": {{"cost": {{"input": 1, "output": 2}}}},
                 "odd": {{"cost": "ask"}},
                 "none": {{}}}}}},
               "openai": {{"models": {{"o": {{"cost": {{"input": 1, "output": 2}}}}}}}},
               "google": {{"models": {{"g-3": {{"cost": {{"input": 1, "output": 2}}}}}}}},
               "other": {{"models": []}}}}"#
        )
    }

    fn prices() -> Prices {
        Prices::read(list(4.).as_bytes()).unwrap()
    }

    #[test]
    fn each_kind_of_token_has_its_price() {
        let tokens = Tokens {
            input: 10,
            cache_read: 20,
            cache_write: 30,
            cache_write_1h: 10,
            output: 1000,
            ..Tokens::default()
        };
        let sum = 10. * 4. + 20. + 20. * 5. + 10. * 5. * 1.6 + 1000. * 10.;
        close(prices().cost(Harness::Claude, "a[1m]", &tokens), sum / 1e6);
        let fast = Tokens {
            input: 10,
            fast: true,
            ..Tokens::default()
        };
        close(prices().cost(Harness::Claude, "a", &fast), 400. / 1e6);
        // Neither mode has a price for these.
        let fast = Tokens {
            fast: true,
            ..tokens
        };
        assert_eq!(prices().cost(Harness::Claude, "a", &fast), None);
        assert_eq!(prices().cost(Harness::Codex, "o", &tokens), None);
    }

    #[test]
    fn a_large_call_costs_more_and_several_together_are_not_guessed() {
        let mut tokens = Tokens {
            input: 101,
            context: Some(101),
            ..Tokens::default()
        };
        close(prices().cost(Harness::Claude, "a", &tokens), 808. / 1e6);
        tokens.context = None;
        assert_eq!(prices().cost(Harness::Claude, "a", &tokens), None);
        tokens.input = 100;
        close(prices().cost(Harness::Claude, "a", &tokens), 400. / 1e6);
    }

    #[test]
    fn only_a_listed_model_has_a_price() {
        let one = Tokens {
            input: 1_000_000,
            ..Tokens::default()
        };
        let known = |harness, model| prices().cost(harness, model, &one).is_some();
        // Over the tier's size, but the others have none.
        assert!(known(Harness::Codex, "o"));
        assert!(known(Harness::Agy, "g-3-high"));
        assert!(known(Harness::Agy, "g-3"));
        assert!(known(Harness::OpenCode, "openai/o"));
        assert!(known(Harness::Agy, "claude-c-high"));
        assert!(known(Harness::Agy, "claude-c"));
        for (harness, model) in [
            (Harness::Agy, "g-3-tiered-high"),
            (Harness::Agy, "claude-c-2-high"),
            (Harness::Agy, "o"),
            (Harness::Codex, "o-high"),
            (Harness::Codex, "a"),
            (Harness::Claude, "odd"),
            (Harness::Claude, "none"),
            (Harness::Claude, ""),
            (Harness::Pi, "reseller/o"),
        ] {
            assert!(!known(harness, model), "{harness:?} {model}");
        }
    }

    #[test]
    fn a_model_listed_at_nothing_is_free() {
        let tokens = Tokens {
            input: 10,
            cache_read: 20,
            output: 30,
            ..Tokens::default()
        };
        let cost = prices().cost(Harness::Claude, "free", &tokens);
        assert_eq!(cost, Some(0.));
    }

    #[test]
    fn a_fetched_list_replaces_the_prices_and_a_bad_one_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let one = Tokens {
            input: 1,
            ..Tokens::default()
        };
        let of = |book: &Book, model| book.prices().cost(Harness::Claude, model, &one);
        let wait = |book: &Book| {
            while book.fetching.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(5));
            }
        };

        let mut book = Book::open(dir.path());
        let shipped = of(&book, "claude-opus-5-6");
        assert!(shipped.is_some());
        book.refresh(|| Ok(br#"{"anthropic": {}}"#.to_vec()));
        wait(&book);
        assert_eq!(of(&book, "claude-opus-5-6"), shipped);
        assert!(!dir.path().join(FILE).exists());
        book.refresh(|| unreachable!("it was tried just now"));

        let mut book = Book::open(dir.path());
        book.refresh(|| Ok(list(4.).into_bytes()));
        wait(&book);
        close(of(&book, "a"), 4. / 1e6);
        // One it leaves out keeps its price.
        assert_eq!(of(&book, "claude-opus-5-6"), shipped);

        let mut book = Book::open(dir.path());
        close(of(&book, "a"), 4. / 1e6);
        book.refresh(|| unreachable!("it is fresh"));
    }
}
