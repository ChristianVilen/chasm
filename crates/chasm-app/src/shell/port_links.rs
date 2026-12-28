//! Where a click on a web page's port goes, by the rule of a link in a chat
//! ([`super::web_links`]): the browser beside a chat, or with Shift the
//! system browser. The sidebar, the menus, the palette and the Processes
//! popover all go by this.
//!
//! The chat is the one of the line the port is on, else the agent's whose
//! command listens. A terminal's port, or one of a process Chasm didn't
//! start, opens beside the chat in view if that is in the same worktree,
//! else beside one there with a browser open, else the latest there.
//!
//! The system browser takes a page without such a chat, one where this
//! build has no browser, and one whose port several worktrees listen on:
//! only its name tells it apart, and the preview takes no names.

use chasm_protocol::{JobOwner, SessionId};
use gpui::{App, Context, WeakEntity, Window};

use super::web_links::{LinkFrom, SYSTEM_CLICK};
use super::*;
use crate::resources::{Latest, LinePort};

impl Shell {
    /// The agent whose browser shows the page of `port`, and its name.
    /// `line` is the agent whose line the port was chosen on.
    pub(super) fn port_browser(
        &self,
        port: &LinePort,
        line: Option<SessionId>,
        cx: &App,
    ) -> Option<(SessionId, String)> {
        port.beside_url()?;
        let beside = |session| self.web_link_browser(LinkFrom::Chat(session), cx);
        if let Some(line) = line {
            return beside(line);
        }
        let owner = Latest::get_for(self.host.id(), cx).and_then(|jobs| {
            let job = (jobs.jobs.iter()).find(|j| (j.pid, j.start_us) == port.job)?;
            match job.owner {
                JobOwner::Agent { session } => Some(session),
                _ => None,
            }
        });
        owner.and_then(beside).or_else(|| {
            let worktree = port.worktree.as_ref()?;
            let here = self.chat_in_view().filter(|id| {
                (self.all.agent(*id)).is_some_and(|a| a.worktree.as_ref() == Some(worktree))
            });
            beside(here.or_else(|| self.worktree_browser(worktree, cx))?)
        })
    }

    /// Opens the page of `port` beside its chat, which shows, or in the
    /// system browser if `outside` or without one.
    pub(super) fn open_port(
        &mut self,
        port: &LinePort,
        line: Option<SessionId>,
        outside: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let beside = (!outside).then(|| self.port_browser(port, line, cx));
        match beside.flatten() {
            Some((session, _)) => {
                self.chosen.clear();
                self.chosen_worktrees.clear();
                self.close_processes(cx);
                self.open_beside_chat(session, port.raw_url(), window, cx);
            }
            None if self.host.id().is_local() => {
                crate::dev_control::open_url(&port.external_url(), cx)
            }
            None => self.open_server_page(port.listener.port, cx),
        }
    }

    /// What a click on `port` does, for its tooltip.
    pub(super) fn port_hint(&self, port: &LinePort, line: Option<SessionId>, cx: &App) -> String {
        match self.port_browser(port, line, cx) {
            Some((_, name)) => format!(
                "Click to open in Chasm's browser beside {name}\n\
                 {SYSTEM_CLICK} to open in the system browser"
            ),
            None => "Click to open in the system browser".to_owned(),
        }
    }

    /// [`Self::port_hint`] for the lines of the sidebar, as of the hover.
    pub(super) fn port_hints(shell: WeakEntity<Self>) -> sidebar::PortHint {
        Rc::new(move |port, line, cx| {
            (shell.upgrade()).map_or_else(String::new, |s| s.read(cx).port_hint(port, line, cx))
        })
    }
}

#[cfg(test)]
#[path = "port_links_tests.rs"]
mod tests;
