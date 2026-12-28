//! Opening a server's ports on this machine from the sidebar, menus, the
//! palette and links. A port is forwarded when first asked for.

use std::time::Duration;

use chasm_client::tunnel::Forwarded;
use gpui::{ClipboardItem, Context};

use super::*;
use crate::hosts::ServerId;
use crate::remote_ports::{self, ServerPorts};
use crate::sidebar::menu::PortPick;

/// How long a port may take before the window says that it is on its way.
const PATIENCE: Duration = Duration::from_millis(700);

/// What to do with a server's port once this machine reaches it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PortUse {
    /// Open this address, which names the server's own port.
    Open(String),
    /// Copy this address, as it works here.
    CopyUrl(String),
    /// Copy `localhost:PORT`.
    CopyHost,
    /// Only say where it is.
    Forward,
}

impl Shell {
    /// Opens `url`, an address on this shell's server itself, in the
    /// system browser. Returns false if it isn't one.
    pub(super) fn open_own_url(&mut self, url: &str, cx: &mut Context<Self>) -> bool {
        match remote_ports::own_port(url).filter(|_| !self.host.id().is_local()) {
            Some(port) => {
                self.use_port(port, PortUse::Open(url.to_owned()), cx);
                true
            }
            None => false,
        }
    }

    /// Opens the page on the server's `port` in the system browser.
    pub(super) fn open_server_page(&mut self, port: u16, cx: &mut Context<Self>) {
        self.use_port(port, PortUse::Open(remote_ports::page(port)), cx);
    }

    /// Forwards the server's `port` unless it is already, then does `then`,
    /// or says why it can't.
    pub(super) fn use_port(&mut self, port: u16, then: PortUse, cx: &mut Context<Self>) {
        let hosts = crate::hosts::HostRegistry::global(cx);
        let registry = hosts.read(cx);
        let Some(forwards) = registry.entry(self.host.id()).and_then(|e| e.forwards()) else {
            return;
        };
        let server = registry.host_display_name(self.host.id()).to_owned();
        let slow = cx.spawn({
            let text = format!("Connecting to {server} to open port {port}…");
            async move |this, cx| {
                cx.background_executor().timer(PATIENCE).await;
                let _ = this.update(cx, |_, cx| say(text, false, cx));
            }
        });
        let opened = cx.background_spawn(async move { forwards.open(port) });
        cx.spawn(async move |this, cx| {
            let opened = opened.await;
            drop(slow);
            let _ = this.update(cx, |_, cx| {
                match opened {
                    Ok(f) => reached(&server, f, then, cx),
                    Err(e) => {
                        if let Some(text) = remote_ports::failure(&server, port, &e) {
                            say(text, true, cx);
                        }
                    }
                }
                // What the sidebar says of the port changed, and what a page
                // in the server's browsers may reach.
                hosts.update(cx, |_, cx| cx.notify());
                cx.notify();
            });
        })
        .detach();
    }

    /// Does what a menu of `server` offered for its `port`.
    pub(super) fn port_picked(
        &mut self,
        server: &ServerId,
        port: u16,
        pick: PortPick,
        cx: &mut Context<Self>,
    ) {
        let then = match pick {
            PortPick::Open => PortUse::Open(remote_ports::page(port)),
            PortPick::CopyUrl => PortUse::CopyUrl(remote_ports::page(port)),
            PortPick::CopyHost => PortUse::CopyHost,
            PortPick::Forward => PortUse::Forward,
            PortPick::Stop => return Self::stop_forwarding(server, port, cx),
        };
        self.use_port(port, then, cx);
    }

    fn stop_forwarding(server: &ServerId, port: u16, cx: &mut Context<Self>) {
        let host = HostId::Remote(server.clone());
        let hosts = crate::hosts::HostRegistry::global(cx);
        let registry = hosts.read(cx);
        let Some(forwards) = registry.entry(&host).and_then(|e| e.forwards()) else {
            return;
        };
        let server = registry.host_display_name(&host).to_owned();
        if forwards.stop(port) {
            hosts.update(cx, |_, cx| cx.notify());
            say(
                format!("Stopped forwarding port {port} of {server}"),
                false,
                cx,
            );
        }
        cx.notify();
    }

    /// This shell's server and its forwarded ports; `None` for this
    /// machine.
    pub(super) fn server_ports(&self, cx: &App) -> Option<ServerPorts> {
        ServerPorts::of(self.host.id(), cx)
    }
}

fn reached(server: &str, f: Forwarded, then: PortUse, cx: &mut Context<Shell>) {
    let arrow = remote_ports::arrow(server, f);
    match then {
        PortUse::Open(url) => {
            if let Some(url) = remote_ports::here(&url, f.local) {
                crate::dev_control::open_url(&url, cx);
            }
            if f.local != f.remote {
                say(arrow, false, cx);
            }
        }
        PortUse::CopyUrl(url) => {
            if let Some(url) = remote_ports::here(&url, f.local) {
                copied(url.trim_end_matches('/').to_owned(), &arrow, cx);
            }
        }
        PortUse::CopyHost => copied(format!("localhost:{}", f.local), &arrow, cx),
        PortUse::Forward => say(arrow, false, cx),
    }
}

fn copied(text: String, arrow: &str, cx: &mut Context<Shell>) {
    say(format!("Copied {text} ({arrow})"), false, cx);
    if !crate::dev_control::enabled() {
        cx.write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem::new_string(text),
        );
    }
}

/// Says `text` in the window, whichever machine it shows.
fn say(text: String, failed: bool, cx: &mut Context<Shell>) {
    cx.emit(WindowEvent::Say { text, failed });
}

#[cfg(test)]
#[path = "server_ports_tests.rs"]
pub(super) mod tests;
