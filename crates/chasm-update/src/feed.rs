//! Where releases come from: a base URL laid out as GitHub serves release
//! assets.
//!
//! - `<base>/latest/download/<file>`: the latest release's file, used only
//!   to discover its version.
//! - `<base>/download/<tag>/<file>`: a given release's file. Everything the
//!   updater trusts is fetched pinned to the discovered tag, so a release
//!   published mid-check can't mix its files with another's.
//!
//! The default is chasm's GitHub releases. [`FEED_ENV`] names another: an
//! `https://` URL, an `http://` URL on a loopback address, or a `file://`
//! directory, for testing. The manifest's signature applies to every feed.

use std::fs;
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crate::error::{Error, Result};

pub const DEFAULT_FEED: &str = "https://github.com/raine/chasm/releases";
pub const FEED_ENV: &str = "CHASM_UPDATE_FEED";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a read may wait for the next bytes of a body.
const READ_TIMEOUT: Duration = Duration::from_secs(60);
/// How long the manifest, its signature or the changelog may take.
const SMALL_BODY_TIMEOUT: Duration = Duration::from_secs(60);

/// A release feed.
#[derive(Clone, Debug)]
pub struct Feed {
    base: String,
    kind: Kind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Kind {
    Https,
    Loopback,
    File(PathBuf),
}

/// What a conditional fetch came to.
#[derive(Debug, PartialEq, Eq)]
pub enum Fetched {
    /// The ETag still matches.
    NotModified,
    /// No such file: for chasm's own feed's latest manifest, no release
    /// yet.
    NotFound,
    Body {
        bytes: Vec<u8>,
        etag: Option<String>,
    },
}

/// A body being fetched, with its length if known.
pub(crate) type Opened = (Box<dyn Read>, Option<u64>);

impl Feed {
    /// [`FEED_ENV`] if set, else [`DEFAULT_FEED`].
    pub fn for_process() -> Result<Self> {
        match std::env::var(FEED_ENV) {
            Ok(url) if !url.is_empty() => Self::parse(&url),
            _ => Self::parse(DEFAULT_FEED),
        }
    }

    pub fn parse(url: &str) -> Result<Self> {
        let base = url.trim_end_matches('/').to_owned();
        let invalid = |why: &str| Error::Network(format!("invalid update feed {url:?}: {why}"));
        let kind = if base.starts_with("https://") {
            Kind::Https
        } else if let Some(rest) = base.strip_prefix("http://") {
            let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
            if !is_loopback(authority) {
                return Err(invalid("plain http only on a loopback address"));
            }
            Kind::Loopback
        } else if let Some(path) = base.strip_prefix("file://") {
            #[cfg(windows)]
            let path = path.strip_prefix('/').unwrap_or(path);
            if !std::path::Path::new(path).is_absolute() {
                return Err(invalid("a file:// feed needs an absolute path"));
            }
            Kind::File(PathBuf::from(path))
        } else {
            return Err(invalid("expected https://, http://127.0.0.1 or file://"));
        };
        Ok(Self { base, kind })
    }

    /// Whether this is chasm's own feed, whose missing latest release means
    /// nothing has been published yet.
    pub fn is_default(&self) -> bool {
        self.base == DEFAULT_FEED
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    pub(crate) fn latest(&self, file: &str) -> String {
        format!("{}/latest/download/{file}", self.base)
    }

    pub(crate) fn pinned(&self, tag: &str, file: &str) -> String {
        format!("{}/download/{tag}/{file}", self.base)
    }

    /// The web page of a release, for "Show release".
    pub fn release_page(&self, tag: &str) -> String {
        format!("{}/tag/{tag}", self.base)
    }

    fn agent(&self, body_timeout: Option<Duration>) -> ureq::Agent {
        // ring builds with no more than a C compiler; post-quantum key
        // exchange, which only aws-lc-rs offers, buys nothing for files
        // whose manifest is signed.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let tls = ureq::tls::TlsConfig::builder()
            .unversioned_rustls_crypto_provider(provider)
            .build();
        ureq::Agent::config_builder()
            .tls_config(tls)
            .https_only(self.kind == Kind::Https)
            // A loopback feed answers itself; a redirect could only lead
            // off the machine over plain http.
            .max_redirects(if self.kind == Kind::Loopback { 0 } else { 10 })
            .http_status_as_error(false)
            .proxy(if self.kind == Kind::Https {
                ureq::Proxy::try_from_env()
            } else {
                None
            })
            .user_agent(format!("chasm/{}", chasm_build::version()))
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_recv_response(Some(RESPONSE_TIMEOUT))
            .timeout_per_read(Some(READ_TIMEOUT))
            .timeout_recv_body(body_timeout)
            .build()
            .into()
    }

    /// Fetches `url` whole, up to `max` bytes, unless its ETag still is
    /// `etag`.
    pub(crate) fn fetch(&self, url: &str, etag: Option<&str>, max: u64) -> Result<Fetched> {
        if let Kind::File(_) = self.kind {
            return match self.open(url)? {
                None => Ok(Fetched::NotFound),
                Some((mut reader, _)) => Ok(Fetched::Body {
                    bytes: read_capped(&mut reader, url, max)?,
                    etag: None,
                }),
            };
        }
        let mut request = self.agent(Some(SMALL_BODY_TIMEOUT)).get(url);
        if let Some(etag) = etag {
            request = request.header("If-None-Match", etag);
        }
        let response = request.call().map_err(|e| network(url, e))?;
        match response.status().as_u16() {
            304 => Ok(Fetched::NotModified),
            404 => Ok(Fetched::NotFound),
            200 => {
                let etag = response
                    .headers()
                    .get("etag")
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned);
                let mut reader = response.into_body().into_reader();
                Ok(Fetched::Body {
                    bytes: read_capped(&mut reader, url, max)?,
                    etag,
                })
            }
            status => Err(Error::Network(format!("{url} answered {status}"))),
        }
    }

    /// Fetches `url`, which must exist, whole, up to `max` bytes.
    pub(crate) fn fetch_file(&self, url: &str, max: u64) -> Result<Vec<u8>> {
        match self.fetch(url, None, max)? {
            Fetched::Body { bytes, .. } => Ok(bytes),
            Fetched::NotFound => Err(Error::Network(format!("{url} was not found"))),
            Fetched::NotModified => Err(Error::Network(format!("{url} answered 304"))),
        }
    }

    /// Opens `url` for streaming, with its length if known; `None` if it
    /// doesn't exist.
    pub(crate) fn open(&self, url: &str) -> Result<Option<Opened>> {
        if let Kind::File(dir) = &self.kind {
            let relative = url
                .strip_prefix(&self.base)
                .unwrap_or(url)
                .trim_start_matches('/');
            let path = dir.join(relative);
            return match fs::File::open(&path) {
                Ok(file) => {
                    let len = file.metadata().ok().map(|m| m.len());
                    Ok(Some((Box::new(file), len)))
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(Error::at("open", &path)(e)),
            };
        }
        let response = self
            .agent(None)
            .get(url)
            .call()
            .map_err(|e| network(url, e))?;
        match response.status().as_u16() {
            200 => {
                let len = response
                    .headers()
                    .get("content-length")
                    .and_then(|v| v.to_str().ok()?.parse().ok());
                Ok(Some((Box::new(response.into_body().into_reader()), len)))
            }
            404 => Ok(None),
            status => Err(Error::Network(format!("{url} answered {status}"))),
        }
    }
}

/// Whether a URL authority is a loopback host with an optional numeric
/// port, and nothing else: `127.0.0.1`, `localhost` or `[::1]`. User info
/// (`127.0.0.1@example.com`) would name another host.
fn is_loopback(authority: &str) -> bool {
    let (host, port) = match authority.strip_prefix("[::1]") {
        Some(port) => ("[::1]", port),
        None => authority
            .find(':')
            .map_or((authority, ""), |i| authority.split_at(i)),
    };
    let port_ok = port.is_empty()
        || port.strip_prefix(':').is_some_and(|digits| {
            !digits.is_empty()
                && digits.bytes().all(|b| b.is_ascii_digit())
                && digits.parse::<u16>().is_ok()
        });
    matches!(host, "127.0.0.1" | "localhost" | "[::1]") && port_ok
}

fn network(url: &str, error: ureq::Error) -> Error {
    Error::Network(format!("cannot fetch {url}: {error}"))
}

fn read_capped(reader: &mut dyn Read, url: &str, max: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| Error::Network(format!("reading {url}: {e}")))?;
    if bytes.len() as u64 > max {
        return Err(Error::Verification(format!(
            "{url} is larger than {max} bytes"
        )));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feeds_are_https_loopback_or_files() {
        let default = Feed::parse(DEFAULT_FEED).unwrap();
        assert!(default.is_default());
        assert_eq!(
            default.latest("manifest.json"),
            "https://github.com/raine/chasm/releases/latest/download/manifest.json"
        );
        assert_eq!(
            default.pinned("v0.3.0", "CHANGELOG.md"),
            "https://github.com/raine/chasm/releases/download/v0.3.0/CHANGELOG.md"
        );
        assert_eq!(
            default.release_page("v0.3.0"),
            "https://github.com/raine/chasm/releases/tag/v0.3.0"
        );
        for ok in [
            "http://127.0.0.1:8000/",
            "http://localhost:1/feed",
            "http://[::1]:9/x",
            "http://[::1]/",
            "http://localhost",
            #[cfg(unix)]
            "file:///tmp/feed",
            #[cfg(windows)]
            "file:///C:/tmp/feed",
        ] {
            let feed = Feed::parse(ok).unwrap();
            assert!(!feed.is_default(), "{ok}");
            assert!(!feed.base().ends_with('/'));
        }
        for bad in [
            "http://example.com/feed",
            "http://127.0.0.1.example.com/",
            "http://127.0.0.1:80@evil.com/",
            "http://127.0.0.1@evil.com/",
            "http://127.0.0.1:x/",
            "http://127.0.0.1:/",
            "http://127.0.0.1:99999/",
            "http://[::1]evil.com/",
            "http://[::2]/",
            "ftp://x",
            "file://relative",
            "",
        ] {
            assert!(Feed::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn file_feeds_read_files_under_the_base() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("download/v1.0.0")).unwrap();
        fs::write(dir.path().join("download/v1.0.0/x"), "abc").unwrap();
        let feed = Feed::parse(&format!("file://{}", dir.path().display())).unwrap();
        let url = feed.pinned("v1.0.0", "x");
        assert_eq!(feed.fetch_file(&url, 3).unwrap(), b"abc");
        assert!(matches!(
            feed.fetch_file(&url, 2),
            Err(Error::Verification(_))
        ));
        assert_eq!(
            feed.fetch(&feed.latest("x"), None, 3).unwrap(),
            Fetched::NotFound
        );
    }
}
