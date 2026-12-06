//! `chasm ctl peek`: fetches a session's hover preview, as the app does, and
//! prints it as JSON. It subscribes to nothing and marks nothing seen.

use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use chasm_client::{ChannelConnector, Client, ConnState, Event};
use chasm_core::channel::ChannelPaths;
use chasm_model::SessionId;
use chasm_protocol::{FetchBody, FetchError, FetchReq};

const TIMEOUT: Duration = Duration::from_secs(30);

/// Prints the preview; `false` if there is no such session.
pub fn run(paths: &ChannelPaths, session: &str) -> Result<bool> {
    let session: SessionId = session.parse().map_err(anyhow::Error::msg)?;
    let config = crate::config(paths);
    let (client, events) = Client::start(config, ChannelConnector::new(paths.clone(), false));
    let deadline = Instant::now() + TIMEOUT;
    let mut req = None;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let Ok(event) = events.recv_timeout(left) else {
            bail!("no peek from chasmd on channel {}", paths.channel);
        };
        match event {
            // A fetch fails at once unless connected.
            Event::Welcome { .. } if req.is_none() => {
                req = Some(client.fetch(FetchReq::Peek {
                    session,
                    tail: 0,
                    preview: true,
                }));
            }
            Event::Fetched { req: r, body } if Some(r) == req => match body {
                Ok(FetchBody::Peek {
                    preview: Some(preview),
                    ..
                }) => {
                    println!("{}", serde_json::to_string_pretty(&preview)?);
                    return Ok(true);
                }
                Ok(FetchBody::Peek { preview: None, .. }) => {
                    bail!("this chasmd doesn't serve previews; restart it")
                }
                Ok(other) => bail!("unexpected fetch result {other:?}"),
                Err(FetchError::NotFound {}) => {
                    eprintln!("chasm: no session {session}");
                    return Ok(false);
                }
                Err(FetchError::Internal { message }) => bail!("peek failed: {message}"),
                Err(FetchError::Superseded {}) => bail!("peek superseded"),
            },
            Event::ConnectFailed(e) => eprintln!("chasm: cannot connect: {e}"),
            Event::State(ConnState::Incompatible(why)) => bail!("{}", crate::incompatible(&why)),
            _ => {}
        }
    }
}
