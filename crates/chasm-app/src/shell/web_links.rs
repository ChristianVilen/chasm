//! Where a click on a web link in a chat goes, by the terminal's rules
//! ([`super::terminal_links`]): a local page opens in the browser beside
//! the chat, or with Shift in the system browser, and any other page
//! always in the system browser. The tooltip says which, and a right-click
//! offers each. History's preview and a Markdown file rendered in the
//! changes panel link the same way.
//!
//! The browser is the chat's own, a side chat's parent's, the previewed
//! session's agent's in History, or the selected agent's in the changes
//! panel. Without one to show, the system browser takes the page.
//!
//! From a server, a page of the server itself opens in the system browser
//! by way of a port of this machine.

use std::rc::Rc;

use chasm_markup_view::ExplicitLink;
use chasm_protocol::{BrowserUrl, SessionId};
use chasm_terminal_view::LinkTarget;
use chasm_ui::inline_text::{Link, LinkAction};
use gpui::{App, Context, SharedString, WeakEntity, Window};

use super::terminal_links::{LinkRoute, Place, route_for_host};
use super::*;

/// The click that opens a local page in the system browser.
const SYSTEM_CLICK: &str = chasm_editor::by_platform!("⇧-click", "Shift-click");

/// The most characters of a URL its tooltip shows.
const URL_SHOWN: usize = 100;

/// What draws a link.
#[derive(Clone, Copy, Debug)]
pub(super) enum LinkFrom {
    /// The session's chat, with its subagents' panes.
    Chat(SessionId),
    History,
    Changes,
}

impl Shell {
    /// Links the web pages `from` names, reading the shell's state as each
    /// is hovered or clicked.
    pub(super) fn web_links(from: LinkFrom, cx: &Context<Self>) -> ExplicitLink {
        let shell = cx.weak_entity();
        Rc::new(move |url| web_link(url, from, &shell))
    }

    /// The agent whose browser shows a local page linked in `from`.
    fn web_link_browser(&self, from: LinkFrom, cx: &App) -> Option<(SessionId, String)> {
        if !browser::available() {
            return None;
        }
        let session = match from {
            LinkFrom::Chat(session) => session,
            LinkFrom::History => {
                let (host, session) = self.history.as_ref()?.view.read(cx).previewed()?;
                session.filter(|_| host == *self.host.id())?
            }
            LinkFrom::Changes => self.selected()?.agent()?,
        };
        let row = self.all.agent(session)?;
        let owner = match row.side_chat_of {
            Some(parent) => self.all.agent(parent)?,
            None => row,
        };
        let name = || sidebar::model::agent_name(Some(owner));
        (!owner.archived()).then(|| (owner.id, name()))
    }

    pub(super) fn web_link_route(
        &self,
        from: LinkFrom,
        url: &str,
        inverted: bool,
        cx: &App,
    ) -> Option<LinkRoute> {
        let place = Place {
            browser: self.web_link_browser(from, cx),
            ..Place::default()
        };
        let target = LinkTarget::Url(url.to_owned());
        route_for_host(&self.linking_host(from, cx), &target, inverted, &place)
    }

    /// The machine whose pages `from` links: in History the previewed
    /// session's.
    fn linking_host(&self, from: LinkFrom, cx: &App) -> HostId {
        let previewed = match from {
            LinkFrom::History => (self.history.as_ref()).and_then(|h| h.view.read(cx).previewed()),
            LinkFrom::Chat(_) | LinkFrom::Changes => None,
        };
        previewed.map_or_else(|| self.host.id().clone(), |(host, _)| host)
    }

    fn open_web_link(
        &mut self,
        from: LinkFrom,
        url: &str,
        inverted: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.web_link_route(from, url, inverted, cx) {
            Some(LinkRoute::Browser { session, url, .. }) => {
                self.open_beside_chat(session, url, window, cx)
            }
            Some(LinkRoute::System(url)) => crate::dev_control::open_url(&url, cx),
            Some(LinkRoute::ServerPage(url)) => {
                let host = self.linking_host(from, cx);
                match self.peers.get(&host).filter(|_| host != *self.host.id()) {
                    Some(shell) => shell.update(cx, |shell, cx| shell.open_own_url(&url, cx)),
                    None => self.open_own_url(&url, cx),
                };
            }
            _ => {}
        }
    }

    /// Opens the local page at `url` in the browser of `session`, showing
    /// its chat if another has the main area.
    pub(super) fn open_beside_chat(
        &mut self,
        session: SessionId,
        url: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Ok(url) = BrowserUrl::try_from(url) else {
            return;
        };
        let chat = Selection::Agent(session);
        if self.page_open() || self.selected() != Some(chat) {
            self.show(chat, cx);
        }
        self.show_in_browser(session, url, window, cx);
    }
}

/// The link to the web page at `url`; `None` leaves mail and what doesn't
/// parse to the system.
fn web_link(url: &str, from: LinkFrom, shell: &WeakEntity<Shell>) -> Option<Link> {
    let parsed = url::Url::parse(url).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let target: SharedString = url.to_owned().into();
    let (opened, hinted, asked) = (target.clone(), target.clone(), target.clone());
    let (opener, hinter, asker) = (shell.clone(), shell.clone(), shell.clone());
    Some(Link::Action(Rc::new(LinkAction {
        shift: true,
        target,
        open: Box::new(move |window, cx| {
            let inverted = window.modifiers().shift;
            let _ = opener.update(cx, |shell, cx| {
                shell.open_web_link(from, &opened, inverted, window, cx)
            });
        }),
        tooltip: Box::new(move |window, cx| {
            let inverted = window.modifiers().shift;
            let route = (hinter.upgrade())
                .and_then(|shell| shell.read(cx).web_link_route(from, &hinted, inverted, cx));
            let tip = route.map(|route| tip(&route, &hinted)).unwrap_or_default();
            crate::tooltip::text(tip, cx)
        }),
        menu: Some(Box::new(move |at, _, cx| {
            let _ = asker.update(cx, |shell, cx| {
                let browser = match shell.web_link_route(from, &asked, false, cx) {
                    Some(LinkRoute::Browser { session, .. }) => Some(session),
                    _ => None,
                };
                let target = MenuTarget::WebLink {
                    url: asked.to_string(),
                    browser,
                };
                shell.sidebar_event(SidebarEvent::OpenMenu(target, at), cx);
            });
        })),
    })))
}

/// Where a link to `url` goes and what it is, as a terminal's hint says
/// it, and for one that opens in Chasm how to open it outside.
fn tip(route: &LinkRoute, url: &str) -> String {
    let mut shown: String = url.chars().take(URL_SHOWN).collect();
    if shown.len() < url.len() {
        shown.push('…');
    }
    let hint = format!("{} · {shown}", route.hint());
    match route {
        LinkRoute::Browser { .. } => {
            format!("{hint}\n{SYSTEM_CLICK} to open in the system browser")
        }
        _ => hint,
    }
}

#[cfg(test)]
#[path = "web_links_tests.rs"]
mod tests;
