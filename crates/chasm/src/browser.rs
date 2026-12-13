//! Ask the running app to show a local preview beside a chat.

use anyhow::{Context, Result};
use chasm_core::channel::ChannelPaths;
use chasm_protocol::{BrowserUrl, OpenBrowser, ctl};

#[derive(clap::Subcommand)]
pub enum Command {
    /// Open or reuse a chat's browser split. With no URL, show the current
    /// page or the list of local dev servers. Other chats keep their focus.
    /// Example: chasm browser open 5173 --agent feature-x/2 --split left
    Open {
        /// A local HTTP(S) URL, localhost:PORT or a port number
        url: Option<String>,
        /// Target chat by address from `chasm agent list` or session ID.
        /// Defaults to the calling agent (CHASM_SESSION).
        #[arg(long)]
        agent: Option<String>,
        /// Place the browser relative to the chat. Defaults to right for
        /// a new split and keeps an existing split on its current side.
        #[arg(long, value_enum)]
        split: Option<crate::Split>,
    },
}

fn destination(input: String) -> Result<BrowserUrl> {
    let url = if input.bytes().all(|b| b.is_ascii_digit()) {
        let port = input
            .parse::<u16>()
            .context("expected a port from 1 to 65535")?;
        format!("http://localhost:{port}")
    } else if input.contains("://") {
        input
    } else {
        format!("http://{input}")
    };
    BrowserUrl::try_from(url).map_err(anyhow::Error::msg)
}

pub fn run(paths: &ChannelPaths, Command::Open { url, agent, split }: Command) -> Result<()> {
    let url = url.map(destination).transpose()?;
    let session = match agent.as_deref() {
        Some(target) => crate::agent::Ctx::connect(paths)?.resolve(target)?.id(),
        None => crate::agent::me().context(
            "choose a chat with --agent <address> from `chasm agent list`, e.g. chasm browser open 5173 --agent feature-x",
        )?,
    };
    let open = OpenBrowser {
        session,
        split: split.map(Into::into),
        url,
    };
    match crate::request(paths, ctl::Request::OpenBrowser(open))? {
        ctl::Response::BrowserRequested => {
            let target = agent.unwrap_or_else(|| session.to_string());
            println!("Requested a browser split for {target}. It appears when you view that chat.");
            Ok(())
        }
        other => Err(crate::unexpected("browser request", other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_destinations_are_local() {
        for (input, url) in [
            ("5173", "http://localhost:5173/"),
            ("127.0.0.1:8080/a", "http://127.0.0.1:8080/a"),
            ("https://[::1]:8000/?x=1#b", "https://[::1]:8000/?x=1#b"),
        ] {
            let dest = destination(input.into()).unwrap();
            assert_eq!(dest.as_str(), url);
            assert!(!format!("{dest:?}").contains(url));
        }
        for input in [
            "",
            "0",
            "99999",
            "localhost.example",
            "https://localhost@evil.test",
            "http://user:pw@localhost",
            "https://example.test",
            "file:///tmp/test",
            "0.0.0.0:80",
        ] {
            assert!(destination(input.into()).is_err(), "{input}");
        }
    }
}
