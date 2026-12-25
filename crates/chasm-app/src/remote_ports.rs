//! A server's ports as this machine reaches them: what the sidebar, menus
//! and links say of them, and how an address on the server is rewritten to
//! one that works here.
//!
//! [`crate::hosts::HostRegistry`] keeps one [`Forwards`] per server.

use chasm_client::tunnel::{ForwardError, Forwarded, PortForwarder};
use gpui::App;

use crate::hosts::{HostId, HostRegistry};

/// What opens one server's ports on this machine's loopback.
pub trait Forwards: Send + Sync {
    /// Forwards the server's `port`, or tells where it is forwarded
    /// already. Blocks while it connects.
    fn open(&self, port: u16) -> Result<Forwarded, ForwardError>;
    /// The ports forwarded, by the server's number.
    fn list(&self) -> Vec<Forwarded>;
    fn stop(&self, port: u16) -> bool;
    /// Closes the connection, keeping the ports, until [`Self::resume`].
    fn suspend(&self);
    fn resume(&self);
    /// Connects now if the connection is down and a port wants it.
    fn retry(&self);
    /// Finds out soon whether the connection still works.
    fn probe(&self);
    /// Stops forwarding, for good.
    fn end(&self);
}

impl Forwards for PortForwarder {
    fn open(&self, port: u16) -> Result<Forwarded, ForwardError> {
        self.open(port)
    }
    fn list(&self) -> Vec<Forwarded> {
        self.list()
    }
    fn stop(&self, port: u16) -> bool {
        self.stop(port)
    }
    fn suspend(&self) {
        self.suspend();
    }
    fn resume(&self) {
        self.resume();
    }
    fn retry(&self) {
        self.retry();
    }
    fn probe(&self) {
        self.probe();
    }
    fn end(&self) {
        self.end();
    }
}

/// A server's name and which of its ports are forwarded now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ServerPorts {
    pub server: String,
    pub forwarded: Vec<Forwarded>,
}

impl ServerPorts {
    /// Those of `host`; `None` for this machine.
    pub fn of(host: &HostId, cx: &App) -> Option<Self> {
        if host.is_local() {
            return None;
        }
        let registry = HostRegistry::try_global(cx)?;
        let entry = registry.read(cx).entry(host)?;
        Some(Self {
            server: entry.display_name().to_owned(),
            forwarded: entry.forwards().map(|f| f.list()).unwrap_or_default(),
        })
    }

    /// The port on this machine that stands for the server's `port`.
    pub fn local(&self, port: u16) -> Option<u16> {
        (self.forwarded.iter())
            .find(|f| f.remote == port)
            .map(|f| f.local)
    }

    /// Where the server's `port` is, and where it is here if forwarded.
    pub fn place(&self, port: u16) -> String {
        match self.local(port) {
            Some(local) => arrow(
                &self.server,
                Forwarded {
                    remote: port,
                    local,
                },
            ),
            None => format!(":{port} on {}", self.server),
        }
    }
}

/// How the app says that a port of this machine stands for a server's.
pub fn arrow(server: &str, f: Forwarded) -> String {
    format!("localhost:{} → {server} :{}", f.local, f.remote)
}

/// What the app says when the server's `port` couldn't be opened; `None` if
/// the user stopped it.
pub fn failure(server: &str, port: u16, error: &ForwardError) -> Option<String> {
    Some(match error {
        ForwardError::NothingListens => format!("Nothing listens on port {port} on {server}."),
        ForwardError::NoAnswer => format!("Port {port} on {server} doesn't answer."),
        ForwardError::NoLocalPort(why) => {
            format!("Can't open port {port} of {server}: no port is free on this machine ({why}).")
        }
        ForwardError::Outdated => format!(
            "Chasm on {server} is too old to open its ports here. Update it there and try again."
        ),
        ForwardError::Unreachable(why) => {
            format!("Can't open port {port} of {server}: the server can't be reached ({why}).")
        }
        ForwardError::Disconnected => {
            format!("{server} is disconnected. Reconnect it to open its ports.")
        }
        ForwardError::Stopped => return None,
    })
}

/// The port a server's web address names on the server itself; `None` for
/// any other address.
pub fn own_port(url: &str) -> Option<u16> {
    let parsed = url::Url::parse(url).ok()?;
    (matches!(parsed.scheme(), "http" | "https")
        && crate::shell::link_policy::is_local_only_url(url))
    .then(|| parsed.port_or_known_default())?
    .filter(|p| *p != 0)
}

/// `url`, an address on the server itself, with `port` of this machine in
/// place of its own. The rest stays, a name under `localhost` too, which a
/// server may tell its sites apart by.
pub fn here(url: &str, port: u16) -> Option<String> {
    let mut url = url::Url::parse(url).ok()?;
    let keeps = match url.host()? {
        url::Host::Domain(_) => true,
        // Only these two are bound here.
        url::Host::Ipv4(ip) => ip == std::net::Ipv4Addr::LOCALHOST,
        url::Host::Ipv6(ip) => ip == std::net::Ipv6Addr::LOCALHOST,
    };
    if !keeps {
        url.set_host(Some("localhost")).ok()?;
    }
    url.set_port(Some(port)).ok()?;
    Some(url.into())
}

/// The address of the server's `port` as its own browser would open it.
pub fn page(port: u16) -> String {
    format!("http://localhost:{port}")
}

#[cfg(test)]
pub mod tests {
    use std::sync::Mutex;

    use super::*;

    /// Forwards without a server: each port to the one `offset` above it,
    /// or as `fails` says.
    #[derive(Default)]
    pub struct FakeForwards {
        pub offset: u16,
        pub fails: Mutex<Option<ForwardError>>,
        pub forwarded: Mutex<Vec<Forwarded>>,
        /// Calls other than of `open`, `list` and `stop`.
        pub calls: Mutex<Vec<&'static str>>,
    }

    impl FakeForwards {
        fn call(&self, name: &'static str) {
            self.calls.lock().unwrap().push(name);
        }
    }

    impl Forwards for FakeForwards {
        fn open(&self, port: u16) -> Result<Forwarded, ForwardError> {
            if let Some(e) = &*self.fails.lock().unwrap() {
                return Err(e.clone());
            }
            let f = Forwarded {
                remote: port,
                local: port + self.offset,
            };
            let mut forwarded = self.forwarded.lock().unwrap();
            if !forwarded.contains(&f) {
                forwarded.push(f);
            }
            Ok(f)
        }
        fn list(&self) -> Vec<Forwarded> {
            self.forwarded.lock().unwrap().clone()
        }
        fn stop(&self, port: u16) -> bool {
            let mut forwarded = self.forwarded.lock().unwrap();
            let before = forwarded.len();
            forwarded.retain(|f| f.remote != port);
            forwarded.len() != before
        }
        fn suspend(&self) {
            self.call("suspend");
        }
        fn resume(&self) {
            self.call("resume");
        }
        fn retry(&self) {
            self.call("retry");
        }
        fn probe(&self) {
            self.call("probe");
        }
        fn end(&self) {
            self.call("end");
        }
    }

    #[test]
    fn a_server_s_own_web_addresses_are_told_from_others() {
        for (url, port) in [
            ("http://localhost:5173/app?x=1#top", 5173),
            ("http://127.0.0.1:3000", 3000),
            ("http://[::1]:4000/", 4000),
            ("http://0.0.0.0:8000/", 8000),
            ("http://app.localhost:8080/", 8080),
            ("http://localhost/", 80),
            ("https://localhost/", 443),
        ] {
            assert_eq!(own_port(url), Some(port), "{url}");
        }
        for url in [
            "https://example.com:5173/",
            "file:///home/dev/index.html",
            "ftp://localhost:21/",
            "localhost:5173",
            "/etc/hosts",
        ] {
            assert_eq!(own_port(url), None, "{url}");
        }
    }

    #[test]
    fn an_address_keeps_all_but_what_this_machine_changes() {
        for (url, now) in [
            (
                "http://localhost:5173/a/b?q=1&r=%20#top",
                "http://localhost:5174/a/b?q=1&r=%20#top",
            ),
            ("http://127.0.0.1:5173/", "http://127.0.0.1:5174/"),
            ("http://[::1]:5173/", "http://[::1]:5174/"),
            ("http://0.0.0.0:5173/x", "http://localhost:5174/x"),
            ("http://127.0.0.2:5173/x", "http://localhost:5174/x"),
            ("http://[::]:5173/x", "http://localhost:5174/x"),
            ("http://shop.localhost:5173/", "http://shop.localhost:5174/"),
            ("https://localhost/x", "https://localhost:5174/x"),
        ] {
            assert_eq!(here(url, 5174).as_deref(), Some(now));
        }
    }

    #[test]
    fn every_failure_names_the_server() {
        for error in [
            ForwardError::NothingListens,
            ForwardError::NoAnswer,
            ForwardError::NoLocalPort("in use".into()),
            ForwardError::Outdated,
            ForwardError::Unreachable("timed out".into()),
            ForwardError::Disconnected,
        ] {
            let said = failure("build-box", 5173, &error).unwrap();
            assert!(said.contains("build-box"), "{said}");
        }
        assert_eq!(failure("build-box", 1, &ForwardError::Stopped), None);
    }
}
