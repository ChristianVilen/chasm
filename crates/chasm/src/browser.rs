//! Ask the running app to show the calling agent's local preview.

use anyhow::{Context, Result};
use chasm_core::channel::ChannelPaths;
use chasm_protocol::{BrowserUrl, OpenBrowser, ctl};

#[derive(clap::Subcommand)]
pub enum Command {
    /// Open or reuse the browser split in your own chat (CHASM_SESSION).
    /// Other chats keep their focus. With no URL, show the current page
    /// or the list of local dev servers.
    Open {
        /// A local HTTP(S) URL, localhost:PORT or a port number
        url: Option<String>,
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

pub fn run(paths: &ChannelPaths, Command::Open { url }: Command) -> Result<()> {
    let session = crate::agent::me()
        .context("browser open requires a valid CHASM_SESSION from a chasm agent")?;
    let open = OpenBrowser {
        session,
        url: url.map(destination).transpose()?,
    };
    match crate::request(paths, ctl::Request::OpenBrowser(open))? {
        ctl::Response::BrowserRequested => {
            println!("Requested the browser split for chat {session}.");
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
