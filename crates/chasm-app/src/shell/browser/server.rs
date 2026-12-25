//! The pane beside a chat on a server. Its page loads from the port of
//! this machine that stands for the server's, and is kept from every
//! other loopback port here ([`ServerPorts::rules`]); what the user sees
//! names the server's own ports.
use std::sync::Arc;
use std::time::Duration;

use chasm_client::ssh::SshError;
use chasm_client::tunnel::{ForwardError, Forwarded};
use futures_lite::future;
use gpui::Task;

use super::*;
use crate::hosts::{HostRegistry, HostStatus};
use crate::remote_ports::{self, Forwards, ServerPorts};

/// The status of a page that didn't load, from either host.
pub(super) const CANNOT_LOAD: &str = "Cannot load this page. Check the server and try again.";
/// How long a page may take to open before the pane says what it waits
/// for.
const PATIENCE: Duration = Duration::from_millis(700);
/// How long a page waits for the worktree's other ports, which it may call
/// as soon as it loads.
const OTHERS: Duration = Duration::from_millis(1500);
/// How long until the server is tried again while only its ports fail.
const RETRY: Duration = Duration::from_secs(2);

/// What a browser knows of the server its chat is on.
#[derive(Default)]
pub(super) struct Server {
    /// The ports the page may reach, as it was last told.
    ports: ServerPorts,
    /// The address here of the page shown, or of the one loading.
    here: Option<String>,
    /// The page's port once it isn't forwarded any more.
    was: Option<Forwarded>,
    /// Counts the times the page was to go elsewhere and stayed, and why
    /// it did the last time.
    stays: (u64, String),
    /// The server's address that is on its way or didn't open, which a
    /// reload opens.
    going: Option<String>,
    /// Counts the addresses opened: only the last one's answer counts.
    trip: u64,
    /// The worktree's ports that were forwarded for the page. One the user
    /// stops isn't forwarded again.
    asked: HashSet<u16>,
    /// The connection the page loaded over, as [`Forwards::connections`]
    /// counts them.
    connection: u64,
    /// The server can't be reached; the page loads again once it can.
    away: bool,
    /// The page failed to load, and nothing is wrong with its port: it was
    /// loaded once more.
    retried: bool,
    /// Whether a page was loaded when the one on its way began to load.
    before: bool,
    /// Waits for the server's ports to work again.
    returning: Option<Task<()>>,
    /// The addresses the page would have loaded, or `None` for a reload.
    #[cfg(test)]
    pub loads: Vec<Option<String>>,
}

/// `this Mac`, or what else this machine is called.
const THIS: &str = if cfg!(target_os = "macos") {
    "this Mac"
} else {
    "this computer"
};

impl Server {
    pub fn new(host: &crate::hosts::HostId, cx: &App) -> Option<Self> {
        Some(Self {
            ports: ServerPorts::of(host, cx)?,
            ..Self::default()
        })
    }

    pub fn name(&self) -> &str {
        &self.ports.server
    }

    /// What the pane says of a page elsewhere, which it doesn't open.
    pub fn only(&self) -> String {
        format!("Only pages of {} can open here.", self.name())
    }

    fn port_here(&self) -> Option<u16> {
        remote_ports::own_port(self.here.as_deref()?)
    }

    /// The server's port the page is on, and the one here it loads from.
    pub fn page(&self) -> Option<Forwarded> {
        self.ports.at(self.port_here()?)
    }

    /// The server's address of the page shown.
    fn there(&self) -> Option<String> {
        self.ports.there(self.here.as_deref()?, self.port_here())
    }

    /// What an agent is told of the ports that its page can't call by their
    /// number.
    pub fn blocked(&self) -> Option<String> {
        let own = self.page();
        let parts: Vec<_> = (self.ports.moved())
            .filter(|f| own != Some(*f))
            .map(|f| match own.is_some_and(|own| own.local == f.remote) {
                true => format!(
                    "Calls from this page to port {} reach the page's own server instead.",
                    f.remote
                ),
                false => format!(
                    "Port {} isn't free on the user's machine, so calls from this page to it \
                     are blocked.",
                    f.remote
                ),
            })
            .collect();
        (!parts.is_empty()).then(|| parts.join(" "))
    }

    /// The ports whose number something else has here, which a page can't
    /// reach by it.
    fn taken(&self) -> Option<String> {
        let own = self.page();
        let mut parts = Vec::new();
        for f in self.ports.moved() {
            parts.push(if own == Some(f) {
                format!(
                    "Port {} isn't free on {THIS}, so the page loads from localhost:{}.",
                    f.remote, f.local
                )
            } else if own.is_some_and(|own| own.local == f.remote) {
                // The same address as the page's own, which no rule tells
                // apart.
                format!(
                    "The page's calls to localhost:{} reach the page's own server, as it loads \
                     from that port.",
                    f.remote
                )
            } else {
                format!(
                    "Port {} isn't free on {THIS}, so the page's calls to localhost:{} are blocked.",
                    f.remote, f.remote
                )
            });
        }
        (!parts.is_empty()).then(|| parts.join(" "))
    }
}

/// Where a server takes the files that a prompt to it names.
pub(super) struct Store {
    server: String,
    forwards: Arc<dyn Forwards>,
}

impl Store {
    /// Puts the file of `attachment`, which this machine's store has, in
    /// the server's.
    pub fn put(
        &self,
        paths: &chasm_core::channel::ChannelPaths,
        attachment: &chasm_model::Attachment,
    ) -> Result<(), String> {
        let Some(blob) = attachment.blob() else {
            return Ok(());
        };
        let server = &self.server;
        let bytes = std::fs::read(chasm_core::attachments::path(paths, blob.as_str()))
            .map_err(|e| format!("cannot read the note's picture: {e}"))?;
        (self.forwards.put_attachment(&bytes)).map_err(|e| match e {
            SshError::Outdated => format!(
                "Chasm on {server} is too old to take the note's picture. Update it there and \
                 try again."
            ),
            e => format!("The note's picture didn't reach {server}: {e}."),
        })
    }
}

impl Store {
    /// Puts the picture `bytes`, which an agent on the server asked for,
    /// where its `chasm browser` takes it. Returns its name there, or what
    /// to tell the agent.
    pub fn put_picture(&self, bytes: &[u8]) -> Result<String, String> {
        if bytes.len() > chasm_client::bridge::MAX_ATTACHMENT_BYTES {
            return Err("The screenshot is too large to send to this server.".into());
        }
        (self.forwards.put_picture(bytes)).map_err(|e| match e {
            SshError::Outdated => "Chasm on this server is too old to take a screenshot. Ask the \
                                   user to update it there, or read the page with `chasm browser \
                                   snapshot`."
                .to_owned(),
            e => format!("The screenshot didn't reach this server: {e}."),
        })?;
        Ok(chasm_core::attachments::id_of(bytes))
    }
}

impl Shell {
    /// Lets the browsers of chats on a server know of its new ports.
    pub(in crate::shell) fn browsers_follow(&self, cx: &mut Context<Self>) {
        if self.host.id().is_local() {
            return;
        }
        for browser in self.browsers.values() {
            browser.update(cx, |b, cx| b.follow(cx));
        }
    }
}

impl Browser {
    fn forwards(&self, cx: &App) -> Option<Arc<dyn Forwards>> {
        let registry = HostRegistry::try_global(cx)?;
        registry.read(cx).entry(self.owner_host.id())?.forwards()
    }

    /// Where the pictures of the notes go first, for a chat on a server.
    pub(super) fn takes_files(&self, cx: &App) -> Option<Store> {
        Some(Store {
            server: self.server.as_ref()?.name().to_owned(),
            forwards: self.forwards(cx)?,
        })
    }

    fn host_status(&self, cx: &App) -> Option<HostStatus> {
        let registry = HostRegistry::try_global(cx)?;
        Some(registry.read(cx).entry(self.owner_host.id())?.status(cx))
    }

    /// `text` from the page, for an agent, which knows only the server's
    /// ports.
    pub(super) fn text_there(&self, text: &str) -> String {
        match self.server.as_ref().and_then(|s| s.page().or(s.was)) {
            Some(own) => remote_ports::text_there(text, own),
            None => text.to_owned(),
        }
    }

    /// How often the page was to go elsewhere and stayed, and why it did
    /// the last time.
    pub(super) fn stays(&self) -> (u64, String) {
        (self.server.as_ref()).map_or_else(Default::default, |s| s.stays.clone())
    }

    /// What the pane says while the server can't be reached.
    pub(super) fn away(&self, cx: &App) -> Option<String> {
        let server = self.server.as_ref().filter(|s| s.away)?;
        Some(match self.host_status(cx) {
            Some(HostStatus::ExplicitlyDisconnected) => format!(
                "{} is disconnected. Reconnect it to go on with the page.",
                server.name()
            ),
            _ => format!("Reconnecting to {}…", server.name()),
        })
    }

    /// Opens `text`, an address on the server as the user or a row gives
    /// it. Returns false if it isn't one.
    pub(super) fn open_there(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        let text = text.trim();
        let url = match text.contains("://") {
            true => text.to_owned(),
            false => format!("http://{text}"),
        };
        let Ok(url) = chasm_protocol::BrowserUrl::try_from(url) else {
            let name = self.server.as_ref().map_or("the server", Server::name);
            self.error = Some(format!(
                "Enter an address on {name}, such as localhost:3000."
            ));
            cx.notify();
            return false;
        };
        self.heading_to(url.as_str(), cx);
        if let Some(server) = &mut self.server {
            server.retried = false;
            server.before = false;
        }
        self.travel(url.as_str().to_owned(), None, cx);
        true
    }

    /// The page went to `url`, which its rules stopped as no forwarded port
    /// answers there. `sent`: with a form's content, which is gone.
    pub(super) fn moved(&mut self, url: &str, sent: bool, cx: &mut Context<Self>) {
        let Some(server) = &mut self.server else {
            return;
        };
        self.loaded = server.before;
        let there = server.ports.there(url, server.port_here());
        match there.filter(|url| chasm_protocol::BrowserUrl::try_from(url.clone()).is_ok()) {
            Some(url) => self.travel(url, Some(sent), cx),
            None => self.stay(NOT_LOCAL.into(), None, cx),
        }
    }

    /// Forwards the port of `url`, an address on the server, and loads the
    /// page from there. `moved` if the page itself went there, which stays
    /// as it is until then: whether it sent something along.
    fn travel(&mut self, url: String, moved: Option<bool>, cx: &mut Context<Self>) {
        let (Some(port), Some(forwards)) = (remote_ports::own_port(&url), self.forwards(cx)) else {
            return;
        };
        let Some(server) = &mut self.server else {
            return;
        };
        server.trip += 1;
        let trip = server.trip;
        if !(moved.is_some() && server.before) {
            server.going = Some(url.clone());
        }
        self.status = Some(LOADING.into());
        let name = server.name().to_owned();
        let slow = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PATIENCE).await;
            let _ = this.update(cx, |b: &mut Self, cx| {
                b.notice = Some(format!("Connecting to {name} to open port {port}…"));
                cx.notify();
            });
        });
        let opened = cx.background_spawn(async move { forwards.open(port) });
        // Beside the page's own, so that they are there when it calls them.
        let others = self.forward_worktree(Some(port), cx);
        cx.spawn(async move |this, cx| {
            let opened = opened.await;
            if opened.is_ok() {
                let patience = cx.background_executor().timer(OTHERS);
                future::or(
                    async {
                        let _ = others.recv().await;
                    },
                    async {
                        patience.await;
                    },
                )
                .await;
            }
            drop(slow);
            let _ = this.update(cx, |b, cx| {
                if b.server.as_ref().is_some_and(|s| s.trip == trip) {
                    b.notice = None;
                    b.arrived(url, port, opened, moved, cx)
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn arrived(
        &mut self,
        url: String,
        port: u16,
        opened: Result<Forwarded, ForwardError>,
        moved: Option<bool>,
        cx: &mut Context<Self>,
    ) {
        match opened {
            Ok(f) if moved == Some(true) => {
                self.guard(cx);
                let name = self.server.as_ref().map_or("", Server::name);
                let said = match f.local == port {
                    true => format!(
                        "The page sent a form to port {port} of {name}, which wasn't open here \
                         yet. It is now: send it again."
                    ),
                    false => format!(
                        "The page sent a form to port {port} of {name}, which it can't reach, as \
                         that port isn't free on {THIS}."
                    ),
                };
                self.stay(said, None, cx);
            }
            Ok(f) => {
                self.guard(cx);
                if let Some(server) = &mut self.server {
                    server.away = false;
                    server.returning = None;
                }
                if let Some(here) = remote_ports::here(&url, f.local) {
                    self.load_here(Some(here), cx);
                }
            }
            Err(ForwardError::Unreachable(_) | ForwardError::Disconnected) => {
                if let Some(server) = &mut self.server {
                    server.going = Some(url);
                }
                self.gone(cx);
            }
            Err(e) => {
                let name = self.server.as_ref().map_or("", Server::name);
                let said = remote_ports::failure(name, port, &e)
                    .unwrap_or_else(|| format!("Port {port} of {name} isn't forwarded any more."));
                self.stay(said, Some(url), cx);
            }
        }
    }

    /// Says why the page isn't elsewhere: beside the one that stays, or as
    /// what became of `going` with none loaded.
    fn stay(&mut self, why: String, going: Option<String>, cx: &mut Context<Self>) {
        let Some(server) = &mut self.server else {
            return;
        };
        if server.before {
            server.stays = (server.stays.0 + 1, why.clone());
            self.loaded = true;
            self.status = None;
            self.error = Some(why);
        } else {
            server.going = going.or(server.going.take());
            self.loaded = false;
            self.status = Some(why);
        }
        cx.notify();
    }

    /// Loads `url`, an address of this machine, or the page again.
    fn load_here(&mut self, url: Option<String>, cx: &mut Context<Self>) {
        let connection = self.forwards(cx).map(|f| f.connections());
        let Some(server) = &mut self.server else {
            return;
        };
        server.connection = connection.unwrap_or_default();
        self.status = Some(LOADING.into());
        self.error = None;
        self.loaded = false;
        #[cfg(test)]
        server.loads.push(url.clone());
        if let Some(url) = url {
            #[cfg(not(test))]
            if let Some(address) = host::address(&url) {
                self.host.load(Some(&address));
            }
            server.here = Some(url);
        } else {
            #[cfg(not(test))]
            self.host.load(None);
        }
        cx.notify();
    }

    /// Keeps the page to the ports forwarded now.
    fn guard(&mut self, cx: &mut Context<Self>) {
        let Some(ports) = ServerPorts::of(self.owner_host.id(), cx) else {
            return;
        };
        let Some(server) = &mut self.server else {
            return;
        };
        self.host.guard(&ports.rules());
        // A page whose port isn't forwarded any more still says where on
        // the server it is.
        if let Some(there) = server.there().filter(|_| !server.away)
            && server.port_here().is_some_and(|p| ports.at(p).is_none())
        {
            server.going = Some(there);
            server.was = server.page().or(server.was);
        }
        server.ports = ports;
    }

    /// Takes up what changed of the server: its ports, what the worktree's
    /// jobs listen on, and whether it is there.
    pub(super) fn follow(&mut self, cx: &mut Context<Self>) {
        let ready = self.host_status(cx).is_some_and(|s| s.is_ready());
        let ports = ServerPorts::of(self.owner_host.id(), cx);
        let (Some(server), Some(ports)) = (&mut self.server, ports) else {
            return;
        };
        if server.ports.server != ports.server {
            server.ports.server.clone_from(&ports.server);
            cx.notify();
        }
        if server.here.is_none() && server.going.is_none() {
            // No page yet: there is nothing to keep up with.
            return;
        }
        if server.ports.forwarded != ports.forwarded {
            self.guard(cx);
        }
        let away = self.server.as_ref().is_some_and(|s| s.away);
        match (ready, away) {
            (false, false) => self.gone(cx),
            // It says whether the server reconnects or was disconnected.
            (false, true) => cx.notify(),
            (true, true) => self.wait_for_ports(cx),
            (true, false) => {
                self.forward_worktree(None, cx);
            }
        }
    }

    /// The server can't be reached: the pane says so until it can.
    fn gone(&mut self, cx: &mut Context<Self>) {
        if let Some(server) = &mut self.server {
            server.away = true;
            self.drop_dialog(cx);
            cx.notify();
            self.wait_for_ports(cx);
        }
    }

    /// Loads the page once its port works again. While the server is
    /// known to be away, [`Self::follow`] hears of its return.
    fn wait_for_ports(&mut self, cx: &mut Context<Self>) {
        let ready = self.host_status(cx).is_some_and(|s| s.is_ready());
        let Some(server) = self.server.as_mut().filter(|_| ready) else {
            return;
        };
        let url = server.going.clone().or_else(|| server.there());
        let Some((port, url)) = url.and_then(|url| Some((remote_ports::own_port(&url)?, url)))
        else {
            return;
        };
        if server.returning.is_some() {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            loop {
                let Ok(Some(forwards)) = this.read_with(cx, |b, cx| b.forwards(cx)) else {
                    return;
                };
                let opened = cx
                    .background_spawn(async move { forwards.open(port) })
                    .await;
                let again = this.update(cx, |b, cx| b.returned(&url, port, opened, cx));
                if !matches!(again, Ok(true)) {
                    return;
                }
                cx.background_executor().timer(RETRY).await;
            }
        });
        if let Some(server) = &mut self.server {
            server.returning = Some(task);
        }
    }

    /// Takes up the page after the server was away. Returns whether to try
    /// its port again.
    fn returned(
        &mut self,
        url: &str,
        port: u16,
        opened: Result<Forwarded, ForwardError>,
        cx: &mut Context<Self>,
    ) -> bool {
        let ready = self.host_status(cx).is_some_and(|s| s.is_ready());
        let connection = self.forwards(cx).map(|f| f.connections());
        let Some(server) = &mut self.server else {
            return false;
        };
        if matches!(
            opened,
            Err(ForwardError::Unreachable(_) | ForwardError::Disconnected)
        ) {
            if !ready {
                server.returning.take().into_iter().for_each(Task::detach);
            }
            return ready;
        }
        // This runs in that task, which ends by itself.
        server.returning.take().into_iter().for_each(Task::detach);
        server.away = false;
        cx.notify();
        // Only chasmd was gone, and the page went on.
        let kept = opened.is_ok() && self.loaded && connection == Some(server.connection);
        if kept && server.going.is_none() {
            return false;
        }
        server.trip += 1;
        server.before = false;
        let same = server.going.is_none()
            && matches!(&opened, Ok(f) if Some(f.local) == server.port_here());
        match (opened, same) {
            (Ok(_), true) => {
                self.guard(cx);
                self.load_here(None, cx);
            }
            (opened, _) => self.arrived(url.to_owned(), port, opened, None, cx),
        }
        false
    }

    /// Hears what the page is doing, with the server in mind. Returns the
    /// status to show for it.
    pub(super) fn hear_there(
        &mut self,
        status: Option<String>,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let loaded = self.loaded;
        let Some(server) = &mut self.server else {
            return status;
        };
        match status.as_deref() {
            None => {
                if let Some(url) = self.host.url() {
                    server.here = Some(url);
                }
                server.going = None;
                server.retried = false;
                let there = server.there();
                self.notice = server.taken();
                if let Some(there) = there {
                    self.now_at(shown_address(&there), cx);
                }
            }
            Some(LOADING) => {
                server.before = loaded;
                self.error = None;
            }
            Some(CANNOT_LOAD) => {
                self.find_out(cx);
                return Some(LOADING.into());
            }
            Some(_) => {}
        }
        status
    }

    /// The page didn't load: asks its port why, and loads it once more if
    /// nothing is wrong there, as after the connection broke meanwhile.
    fn find_out(&mut self, cx: &mut Context<Self>) {
        let forwards = self.forwards(cx);
        let Some(server) = &mut self.server else {
            return;
        };
        server.before = false;
        let url = server.going.clone().or_else(|| server.there());
        let port = url.as_deref().and_then(remote_ports::own_port);
        let (Some(url), Some(port), Some(forwards)) = (url, port, forwards) else {
            return;
        };
        if server.away {
            server.going = Some(url);
            return;
        }
        let trip = server.trip;
        let opened = cx.background_spawn(async move { forwards.open(port) });
        cx.spawn(async move |this, cx| {
            let opened = opened.await;
            let _ = this.update(cx, |b, cx| {
                let Some(server) = b.server.as_mut().filter(|s| s.trip == trip) else {
                    return;
                };
                if opened.is_ok() && std::mem::replace(&mut server.retried, true) {
                    return b.stay(CANNOT_LOAD.into(), Some(url), cx);
                }
                b.arrived(url, port, opened, None, cx)
            });
        })
        .detach();
    }

    /// Loads the page again, or what didn't open.
    pub(super) fn reload_there(&mut self, cx: &mut Context<Self>) {
        self.drop_dialog(cx);
        self.error = None;
        let Some(server) = &mut self.server else {
            return;
        };
        server.retried = false;
        server.before = false;
        match (server.going.clone(), server.page()) {
            // It loads once the server is back.
            _ if server.away => self.wait_for_ports(cx),
            (Some(url), _) => self.travel(url, None, cx),
            (None, Some(_)) => self.load_here(None, cx),
            (None, None) => {
                if let Some(url) = server.there() {
                    self.travel(url, None, cx)
                }
            }
        }
        cx.notify();
    }

    /// Gives up an address still on its way, as the page goes elsewhere.
    pub(super) fn turn_back(&mut self) {
        if let Some(server) = &mut self.server {
            server.trip += 1;
            server.going = None;
        }
    }

    /// Opens `url`, which the page asked for in a new window, if it is on
    /// the server. One the pane can't show, by a name under `localhost`,
    /// opens in the system browser. Returns false for any other address.
    pub(super) fn new_window_there(&mut self, url: &str, cx: &mut Context<Self>) -> bool {
        let Some(server) = &self.server else {
            return false;
        };
        let Some(there) = server.ports.there(url, server.port_here()) else {
            return false;
        };
        if chasm_protocol::BrowserUrl::try_from(there.clone()).is_ok() {
            return self.open_there(&there, cx);
        }
        let name = server.name().to_owned();
        let agent = self.agent_acting();
        let (Some(port), Some(forwards)) = (remote_ports::own_port(&there), self.forwards(cx))
        else {
            return true;
        };
        if agent {
            self.notice = Some(format!("Didn't open port {port} of {name} for the agent."));
            self.tell_agent(format!(
                "the page asked to open {there} in a new window; Chasm didn't open it."
            ));
            cx.notify();
            return true;
        }
        let opened = cx.background_spawn(async move { forwards.open(port) });
        cx.spawn(async move |this, cx| {
            let opened = opened.await;
            let _ = this.update(cx, |b, cx| {
                match opened {
                    Ok(f) => {
                        if let Some(here) = remote_ports::here(&there, f.local) {
                            crate::dev_control::open_url(&here, cx);
                            b.notice = Some(format!(
                                "Opened port {port} of {name} in the system browser."
                            ));
                        }
                    }
                    Err(e) => b.error = remote_ports::failure(&name, port, &e),
                }
                cx.notify();
            });
        })
        .detach();
        true
    }

    /// Forwards what the worktree's jobs listen on, each port once, except
    /// `page`, which is opened already. The channel closes when all are.
    fn forward_worktree(
        &mut self,
        page: Option<u16>,
        cx: &mut Context<Self>,
    ) -> async_channel::Receiver<()> {
        let (done, wait) = async_channel::bounded(1);
        let forwards = self.forwards(cx);
        let jobs = crate::resources::Latest::get_for(self.owner_host.id(), cx);
        let (Some(forwards), Some(jobs)) = (forwards, jobs) else {
            return wait;
        };
        let ports: HashSet<u16> = (jobs.jobs.iter())
            .filter(|job| self.is_own(job))
            .flat_map(|job| job.ports.iter().map(|p| p.port))
            .collect();
        let Some(server) = &mut self.server else {
            return wait;
        };
        server.asked.extend(page);
        for port in ports {
            if server.asked.contains(&port) || server.ports.local(port).is_some() {
                continue;
            }
            server.asked.insert(port);
            let (forwards, done) = (forwards.clone(), done.clone());
            let opened = cx.background_spawn(async move { forwards.open(port) });
            cx.spawn(async move |this, cx| {
                let opened = opened.await;
                let _ = this.update(cx, |b, cx| {
                    if opened.is_ok() {
                        b.guard(cx);
                        if let Some(server) = b.server.as_ref().filter(|_| b.loaded) {
                            b.notice = server.taken().or(b.notice.take());
                        }
                        cx.notify();
                    } else if let Some(server) = &mut b.server {
                        // Tried again when the jobs change.
                        server.asked.remove(&port);
                    }
                });
                drop(done);
            })
            .detach();
        }
        wait
    }

    /// Whether `job` runs in the chat's worktree or for its agent.
    pub(super) fn is_own(&self, job: &chasm_protocol::Job) -> bool {
        (self.worktree.is_some() && self.worktree == job.worktree)
            || matches!(job.owner, chasm_protocol::JobOwner::Agent { session } if session == self.owner)
    }
}

/// What the pane is for, before a page opens.
pub(super) fn intro(name: &str) -> String {
    format!(
        "Pages served on {name} open here, beside the chat, through ports of {THIS}. A page can \
         still load images, scripts and data from other sites. Annotate marks an area and sends \
         the agent your note with a picture of it and its layout."
    )
}
