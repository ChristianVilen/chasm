//! A server's ports as this machine reaches them: what the sidebar, menus
//! and links say of them, and how an address on the server is rewritten to
//! one that works here, and back.
//!
//! [`crate::hosts::HostRegistry`] keeps one [`Forwards`] per server.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use chasm_client::read_file::{self, Facts, Listing};
use chasm_client::send_file::{Transfer, send_file};
use chasm_client::ssh::{SshError, put_attachment, put_picture};
use chasm_client::tunnel::{ForwardError, Forwarded, PortForwarder};
use gpui::App;
use serde_json::json;

use crate::hosts::{HostId, HostRegistry};

/// What opens one server's ports on this machine's loopback, and takes
/// files to it.
pub trait Forwards: Send + Sync {
    /// Forwards the server's `port`, or tells where it is forwarded
    /// already. Blocks while it connects.
    fn open(&self, port: u16) -> Result<Forwarded, ForwardError>;
    /// Whether this machine has the number `port` free to forward the
    /// server's under. Blocks for a moment.
    fn free(&self, port: u16) -> bool;
    /// The ports forwarded, by the server's number.
    fn list(&self) -> Vec<Forwarded>;
    /// Learns on which ports the server's jobs listen, whose numbers no
    /// port here may take to stand for another.
    fn set_listening(&self, _ports: BTreeSet<u16>) {}
    fn stop(&self, port: u16) -> bool;
    /// Counts the connections made to the server: a change means that what
    /// went through its ports before broke off.
    fn connections(&self) -> u64;
    /// Puts `bytes` in the server's attachment store. Blocks until they
    /// are there.
    fn put_attachment(&self, bytes: &[u8]) -> Result<(), SshError>;
    /// Copies the file at `path` to the server as `name`, for agents there
    /// to read, and returns its path there. Blocks until it is there or
    /// `transfer` is canceled.
    fn send_file(&self, path: &Path, name: &str, transfer: &Transfer) -> Result<String, SshError>;
    /// Puts the picture `bytes` among the server's page pictures, for the
    /// agent there that asked for it. Blocks until it is there.
    fn put_picture(&self, bytes: &[u8]) -> Result<(), SshError>;
    /// Reads the server's file at `path` into `into`, as
    /// [`read_file::read_file`] does.
    fn read_file(
        &self,
        path: &str,
        max: u64,
        cut: bool,
        into: &mut dyn Write,
        stop: &AtomicBool,
    ) -> Result<Facts, SshError>;
    /// Reads the file at `path` as `rev` of the server's repository at
    /// `root` has it, as [`read_file::read_revision`] does.
    fn read_revision(
        &self,
        of: (&str, &str, &str),
        max: u64,
        into: &mut dyn Write,
        stop: &AtomicBool,
    ) -> Result<Facts, SshError>;
    /// Lists the files under the server's folder `root`, as
    /// [`read_file::list_files`] does.
    fn list_files(
        &self,
        root: &str,
        seen: Option<&str>,
        stop: &AtomicBool,
    ) -> Result<Option<Listing>, SshError>;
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
    fn free(&self, port: u16) -> bool {
        self.free(port)
    }
    fn list(&self) -> Vec<Forwarded> {
        self.list()
    }
    fn set_listening(&self, ports: BTreeSet<u16>) {
        self.set_listening(ports);
    }
    fn stop(&self, port: u16) -> bool {
        self.stop(port)
    }
    fn connections(&self) -> u64 {
        self.connections()
    }
    fn put_attachment(&self, bytes: &[u8]) -> Result<(), SshError> {
        put_attachment(&self.config(), bytes)
    }
    fn send_file(&self, path: &Path, name: &str, transfer: &Transfer) -> Result<String, SshError> {
        send_file(&self.config(), path, name, transfer)
    }
    fn put_picture(&self, bytes: &[u8]) -> Result<(), SshError> {
        put_picture(&self.config(), bytes)
    }
    fn read_file(
        &self,
        path: &str,
        max: u64,
        cut: bool,
        mut into: &mut dyn Write,
        stop: &AtomicBool,
    ) -> Result<Facts, SshError> {
        read_file::read_file(&self.config(), path, max, cut, &mut into, stop)
    }
    fn read_revision(
        &self,
        of: (&str, &str, &str),
        max: u64,
        mut into: &mut dyn Write,
        stop: &AtomicBool,
    ) -> Result<Facts, SshError> {
        read_file::read_revision(&self.config(), of, max, &mut into, stop)
    }
    fn list_files(
        &self,
        root: &str,
        seen: Option<&str>,
        stop: &AtomicBool,
    ) -> Result<Option<Listing>, SshError> {
        read_file::list_files(&self.config(), root, seen, stop)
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

    /// The forward whose port on this machine is `local`.
    pub fn at(&self, local: u16) -> Option<Forwarded> {
        (self.forwarded.iter().copied()).find(|f| f.local == local)
    }

    /// What `url`, a loopback address that a page of the server names,
    /// is on the server. `page` is the port the page itself loaded from
    /// here, if one did.
    ///
    /// A page knows no other port of this machine, so its own port is the
    /// one that stands for the server's, as in its links, and any other is
    /// the server's own number. One that the server doesn't use but which
    /// stands for another here is that other's: a page elsewhere on the
    /// server was told it, as a sign-in page is where to return to.
    pub fn there(&self, url: &str, page: Option<u16>) -> Option<String> {
        let port = own_port(url)?;
        let own = page == Some(port);
        let known = self.local(port).is_some();
        let stands = self.at(port).filter(|_| own || !known);
        match stands {
            Some(f) if f.remote != port => with_port(url, f.remote),
            _ => Some(url.to_owned()),
        }
    }

    /// The forwards whose number on this machine isn't the server's, which
    /// something else here has.
    pub fn moved(&self) -> impl Iterator<Item = Forwarded> + '_ {
        (self.forwarded.iter().copied()).filter(|f| f.local != f.remote)
    }

    /// WebKit content rules that keep a page of the server from this
    /// machine's own services: of the loopback ports, whatever they are
    /// asked for by, it reaches only the forwarded ones. One that stands
    /// for a port of another number is only for the pages it serves, as
    /// any other page would mean the server's port of that number.
    ///
    /// A name that isn't loopback's but resolves to it isn't caught.
    pub fn rules(&self) -> String {
        // WebKit's expressions have no alternation.
        const START: &str = "^[a-z]+://([^/]*@)?";
        const OWN: [&str; 4] = [
            r"([^/]*\.)?localhost\.?[:/]",
            r"127\.[0-9]+\.[0-9]+\.[0-9]+[:/]",
            r"0\.0\.0\.0[:/]",
            r"\[::[^/]*\][:/]",
        ];
        // The addresses a forward is bound to, and names for them.
        const BOUND: [&str; 3] = [r"([^/]*\.)?localhost", r"127\.0\.0\.1", r"\[::1\]"];
        let blocks = (OWN.iter()).map(|host| {
            json!({
                "trigger": { "url-filter": format!("{START}{host}") },
                "action": { "type": "block" },
            })
        });
        let allows = (self.forwarded.iter()).flat_map(|f| {
            // WebKit leaves out the port that a scheme stands for.
            let implied: &[&str] = match f.local {
                80 => &["http", "ws"],
                443 => &["https", "wss"],
                _ => &[],
            };
            BOUND
                .iter()
                .flat_map(move |host| {
                    let named = format!("{START}{host}:{}/", f.local);
                    let implied = (implied.iter()).map(move |s| format!("^{s}://([^/]*@)?{host}/"));
                    std::iter::once(named).chain(implied)
                })
                .map(move |filter| {
                    let mut trigger = json!({ "url-filter": filter });
                    if f.local != f.remote {
                        trigger["if-top-url"] = json!([format!("{START}[^/]*:{}/", f.local)]);
                    }
                    json!({
                        "trigger": trigger,
                        "action": { "type": "ignore-previous-rules" },
                    })
                })
        });
        serde_json::Value::from_iter(blocks.chain(allows)).to_string()
    }
}

/// `text`, which a page that loaded from `own.local` here gave, with the
/// page's own port as the server numbers it wherever it follows a name of
/// this machine.
pub fn text_there(text: &str, own: Forwarded) -> String {
    if own.local == own.remote {
        return text.to_owned();
    }
    let port = format!(":{}", own.local);
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(&port) {
        out.push_str(&rest[..at]);
        rest = &rest[at + port.len()..];
        let named = ["localhost", "127.0.0.1", "[::1]"]
            .iter()
            .any(|host| out.ends_with(host));
        match named && !rest.starts_with(|c: char| c.is_ascii_digit()) {
            true => out.push_str(&format!(":{}", own.remote)),
            false => out.push_str(&port),
        }
    }
    out.push_str(rest);
    out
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

fn with_port(url: &str, port: u16) -> Option<String> {
    let mut url = url::Url::parse(url).ok()?;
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
        /// Ports that nothing on the server listens on.
        pub silent: Mutex<Vec<u16>>,
        /// Ports that something else has on this machine.
        pub taken: Mutex<Vec<u16>>,
        pub connections: std::sync::atomic::AtomicU64,
        pub attached: Mutex<Vec<Vec<u8>>>,
        pub pictures: Mutex<Vec<Vec<u8>>>,
        /// The files sent, by name.
        pub files: Mutex<Vec<String>>,
        /// The files the server has to read: what is in them and when they
        /// were last written.
        pub served: Mutex<std::collections::BTreeMap<String, (Vec<u8>, i64)>>,
        /// How many of the hub's fetches [`Self::tell`] went through.
        pub told: Mutex<usize>,
        /// The server doesn't say what is at a path.
        pub away: Mutex<bool>,
        /// The files read, by path.
        pub read: Mutex<Vec<String>>,
        /// The server's chasm takes no pictures of pages.
        pub outdated: std::sync::atomic::AtomicBool,
        /// Why the server takes no attachment or file, if it doesn't.
        pub refuses: Mutex<Option<fn() -> SshError>>,
        /// Calls other than of `open`, `list` and `stop`.
        pub calls: Mutex<Vec<&'static str>>,
    }

    impl FakeForwards {
        fn call(&self, name: &'static str) {
            self.calls.lock().unwrap().push(name);
        }

        /// Answers, as chasmd there, what `hub` asked about files, until it
        /// asks no more.
        pub fn tell(
            &self,
            hub: &gpui::Entity<crate::sync::SyncHub>,
            cx: &mut gpui::VisualTestContext,
        ) {
            use chasm_protocol::FetchReq;
            cx.run_until_parked();
            loop {
                let mut told = self.told.lock().unwrap();
                let next = hub.read_with(cx, |hub, _| hub.asked().get(*told).cloned());
                let Some((req, what)) = next else {
                    return;
                };
                *told += 1;
                drop(told);
                if let FetchReq::FileFacts { paths } = what {
                    let body = match *self.away.lock().unwrap() {
                        true => Err(chasm_protocol::FetchError::Superseded {}),
                        false => Ok(self.facts(&paths)),
                    };
                    hub.update(cx, |hub, cx| hub.answer(req, body, cx));
                    cx.run_until_parked();
                }
            }
        }

        pub fn serve(&self, path: &str, bytes: &[u8], modified_ms: i64) {
            let file = (bytes.to_vec(), modified_ms);
            self.served.lock().unwrap().insert(path.to_owned(), file);
        }

        /// What chasmd there says is at each of `paths`.
        pub fn facts(&self, paths: &[String]) -> chasm_protocol::FetchBody {
            let served = self.served.lock().unwrap();
            let fact = |path: &String| match served.get(path) {
                Some((bytes, modified_ms)) => chasm_protocol::FileFact::File {
                    bytes: bytes.len() as u64,
                    modified_ms: *modified_ms,
                },
                None => chasm_protocol::FileFact::Missing {},
            };
            chasm_protocol::FetchBody::FileFacts {
                facts: paths.iter().map(fact).collect(),
            }
        }
    }

    impl Forwards for FakeForwards {
        fn open(&self, port: u16) -> Result<Forwarded, ForwardError> {
            if let Some(e) = &*self.fails.lock().unwrap() {
                return Err(e.clone());
            }
            if self.silent.lock().unwrap().contains(&port) {
                return Err(ForwardError::NothingListens);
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
        fn free(&self, port: u16) -> bool {
            !self.taken.lock().unwrap().contains(&port)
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
        fn connections(&self) -> u64 {
            self.connections.load(std::sync::atomic::Ordering::Relaxed)
        }
        fn put_attachment(&self, bytes: &[u8]) -> Result<(), SshError> {
            if let Some(why) = *self.refuses.lock().unwrap() {
                return Err(why());
            }
            self.attached.lock().unwrap().push(bytes.to_owned());
            Ok(())
        }
        fn send_file(&self, _: &Path, name: &str, transfer: &Transfer) -> Result<String, SshError> {
            if transfer.is_canceled() {
                return Err(std::io::Error::from(std::io::ErrorKind::Interrupted).into());
            }
            if let Some(why) = *self.refuses.lock().unwrap() {
                return Err(why());
            }
            let mut files = self.files.lock().unwrap();
            files.push(name.to_owned());
            Ok(format!("/srv/pastes/{}/{name}", files.len()))
        }
        fn put_picture(&self, bytes: &[u8]) -> Result<(), SshError> {
            if self.outdated.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(SshError::Outdated);
            }
            self.pictures.lock().unwrap().push(bytes.to_owned());
            Ok(())
        }
        fn read_file(
            &self,
            path: &str,
            max: u64,
            cut: bool,
            into: &mut dyn Write,
            _: &AtomicBool,
        ) -> Result<Facts, SshError> {
            self.read.lock().unwrap().push(path.to_owned());
            if let Some(why) = *self.refuses.lock().unwrap() {
                return Err(why());
            }
            let served = self.served.lock().unwrap();
            let (bytes, modified_ms) =
                (served.get(path)).ok_or_else(|| std::io::Error::other("it doesn't exist"))?;
            let size = bytes.len() as u64;
            if size > max && !cut {
                return Err(std::io::Error::other("it is too large").into());
            }
            into.write_all(&bytes[..size.min(max) as usize])?;
            Ok(Facts {
                size,
                modified_ms: *modified_ms,
            })
        }
        /// It serves `<rev>:<root>/<path>`.
        fn read_revision(
            &self,
            (root, rev, path): (&str, &str, &str),
            max: u64,
            into: &mut dyn Write,
            stop: &AtomicBool,
        ) -> Result<Facts, SshError> {
            self.read_file(&format!("{rev}:{root}/{path}"), max, false, into, stop)
        }
        fn list_files(
            &self,
            root: &str,
            seen: Option<&str>,
            _: &AtomicBool,
        ) -> Result<Option<Listing>, SshError> {
            if let Some(why) = *self.refuses.lock().unwrap() {
                return Err(why());
            }
            let files: Vec<String> = (self.served.lock().unwrap().keys())
                .filter_map(|path| path.strip_prefix(root)?.strip_prefix('/'))
                .map(str::to_owned)
                .collect();
            let digest = files.join(" ");
            Ok((seen != Some(&digest)).then_some(Listing {
                files,
                changed: Vec::new(),
                digest,
            }))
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

    fn ports(forwarded: &[(u16, u16)]) -> ServerPorts {
        ServerPorts {
            server: "build-box".into(),
            forwarded: (forwarded.iter())
                .map(|&(remote, local)| Forwarded { remote, local })
                .collect(),
        }
    }

    #[test]
    fn a_page_s_addresses_are_the_server_s() {
        let ports = ports(&[(5173, 5174), (3000, 3000), (8080, 8081), (80, 8088)]);
        for (url, page, there) in [
            // Its own port, as its links and the address bar have it.
            (
                "http://localhost:5174/a?b#c",
                5174,
                "http://localhost:5173/a?b#c",
            ),
            ("http://127.0.0.1:5174/", 5174, "http://127.0.0.1:5173/"),
            ("http://localhost:8088/x", 8088, "http://localhost/x"),
            // The server's numbers, forwarded or not, taken here or not.
            ("http://localhost:3000/", 5174, "http://localhost:3000/"),
            ("http://localhost:8080/", 5174, "http://localhost:8080/"),
            ("http://localhost:4000/", 5174, "http://localhost:4000/"),
            // What another page was told of where the first one is.
            (
                "http://localhost:5174/back",
                3000,
                "http://localhost:5173/back",
            ),
        ] {
            assert_eq!(ports.there(url, Some(page)).as_deref(), Some(there));
        }
        assert_eq!(ports.there("https://example.com/", Some(5174)), None);
    }

    #[test]
    fn text_names_the_page_s_own_port_as_the_server_does() {
        let own = Forwarded {
            remote: 5173,
            local: 5174,
        };
        for (text, there) in [
            (
                "at App@http://localhost:5174/src/App.tsx:5174:9",
                "at App@http://localhost:5173/src/App.tsx:5174:9",
            ),
            (
                "ws://127.0.0.1:5174, http://[::1]:5174/ and http://shop.localhost:5174",
                "ws://127.0.0.1:5173, http://[::1]:5173/ and http://shop.localhost:5173",
            ),
            (
                "localhost:51740 localhost:3000 example.com:5174 é:5174",
                "localhost:51740 localhost:3000 example.com:5174 é:5174",
            ),
        ] {
            assert_eq!(text_there(text, own), there);
        }
    }

    #[test]
    fn a_number_that_is_both_the_server_s_and_a_stand_in_is_the_server_s() {
        let ports = ports(&[(5173, 5174), (5174, 5175)]);
        let url = "http://localhost:5174/";
        assert_eq!(ports.there(url, Some(5175)).as_deref(), Some(url));
        assert_eq!(
            ports.there(url, Some(5174)).as_deref(),
            Some("http://localhost:5173/"),
            "but the page's own port is its own"
        );
    }

    #[test]
    fn rules_let_a_page_reach_forwarded_ports_alone() {
        let rules: Vec<serde_json::Value> =
            serde_json::from_str(&ports(&[(3000, 3000), (5173, 5174)]).rules()).unwrap();
        let of = |action: &str| {
            (rules.iter())
                .filter(|r| r["action"]["type"] == action)
                .map(|r| r["trigger"].clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(rules.len(), 10);
        assert_eq!(of("block").len(), 4);
        // Blocks come first, as an allowance undoes only those before it.
        assert!(rules[..4].iter().all(|r| r["action"]["type"] == "block"));
        for trigger in of("ignore-previous-rules") {
            let filter = trigger["url-filter"].as_str().unwrap();
            match filter.ends_with(":3000/") {
                true => assert!(trigger.get("if-top-url").is_none()),
                false => {
                    assert!(filter.ends_with(":5174/"), "{filter}");
                    let top = trigger["if-top-url"][0].as_str().unwrap();
                    assert!(top.ends_with(":5174/"), "{top}");
                }
            }
        }
    }

    #[test]
    fn a_scheme_s_own_port_is_allowed_without_its_number() {
        let rules = ports(&[(80, 80)]).rules();
        assert!(
            rules.contains(r"^http://([^/]*@)?127\\.0\\.0\\.1/"),
            "{rules}"
        );
        assert!(rules.contains("^ws://"), "{rules}");
        assert!(!rules.contains("https"), "{rules}");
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
