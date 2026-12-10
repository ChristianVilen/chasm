//! `chasm ctl search`: searches every harness's past sessions, as the app's
//! palette does, and prints each hit as a line of JSON.

use std::time::Instant;

use anyhow::{Result, bail};
use chasm_core::channel::ChannelPaths;
use chasm_protocol::{FetchBody, FetchReq};

use crate::chasmd::Chasmd;

pub fn run(paths: &ChannelPaths, query: &str, limit: u32) -> Result<()> {
    let mut chasmd = Chasmd::connect(paths)?;
    let asked = Instant::now();
    let what = FetchReq::SearchHistory {
        query: query.to_owned(),
        limit,
        profile: None,
    };
    match chasmd.fetch(what)? {
        Ok(FetchBody::SearchHistory { hits, indexing }) => {
            for hit in &hits {
                println!("{}", serde_json::to_string(hit)?);
            }
            eprintln!(
                "chasm: {} hits in {:.1?}{}",
                hits.len(),
                asked.elapsed(),
                if indexing { " (still indexing)" } else { "" }
            );
            Ok(())
        }
        Ok(other) => bail!(crate::unexpected("fetch result", other)),
        Err(e) => bail!(crate::fetch_failed("search", e)),
    }
}
