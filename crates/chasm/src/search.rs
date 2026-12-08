//! `chasm ctl search`: searches every harness's past sessions, as the app's
//! palette does, and prints each hit as a line of JSON.

use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use chasm_client::{ChannelConnector, Client, Event};
use chasm_core::channel::ChannelPaths;
use chasm_protocol::{FetchBody, FetchReq};

const TIMEOUT: Duration = Duration::from_secs(30);

pub fn run(paths: &ChannelPaths, query: &str, limit: u32) -> Result<()> {
    let config = crate::config(paths);
    let (client, events) = Client::start(config, ChannelConnector::new(paths.clone(), false));
    let deadline = Instant::now() + TIMEOUT;
    let mut req = None;
    let mut asked = None;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let Ok(event) = events.recv_timeout(left) else {
            bail!("no search result from chasmd on channel {}", paths.channel);
        };
        crate::connection_event(&event)?;
        match event {
            // A fetch fails at once unless connected.
            Event::Welcome { .. } if req.is_none() => {
                asked = Some(Instant::now());
                req = Some(client.fetch(FetchReq::SearchHistory {
                    query: query.to_owned(),
                    limit,
                    profile: None,
                }));
            }
            Event::Fetched { req: r, body } if Some(r) == req => match body {
                Ok(FetchBody::SearchHistory { hits, indexing }) => {
                    for hit in &hits {
                        println!("{}", serde_json::to_string(hit)?);
                    }
                    let took = asked.map(|t| t.elapsed()).unwrap_or_default();
                    eprintln!(
                        "chasm: {} hits in {took:.1?}{}",
                        hits.len(),
                        if indexing { " (still indexing)" } else { "" }
                    );
                    return Ok(());
                }
                Ok(other) => bail!(crate::unexpected("fetch result", other)),
                Err(e) => bail!(crate::fetch_failed("search", e)),
            },
            _ => {}
        }
    }
}
