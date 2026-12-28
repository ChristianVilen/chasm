//! Copying a session's link, `@session:<id>`, which a composer shows as
//! the session's chip, and its debug info: what chasmd knows of it for a
//! bug report, as `chasm ctl session info` prints it. Also what copying
//! a chat's last command says.

use chasm_model::SessionId;
use chasm_protocol::{FetchBody, FetchError, FetchId, FetchReq};
use gpui::{ClipboardItem, Context};

use super::Shell;
use crate::chat::CommandSought;

/// How many characters of a copied command's first line the notice shows.
const SHOWN: usize = 60;

impl Shell {
    /// Copies `session`'s link, to paste into another chat or save to open
    /// it later.
    pub(super) fn copy_session_link(&mut self, session: SessionId, cx: &mut Context<Self>) {
        let link = crate::links::whole_session(session);
        cx.write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem::new_string(link),
        );
        self.toast("Session link copied", None, cx);
    }

    /// Says what a chat's search for its last command came to.
    pub(super) fn command_sought(&mut self, sought: &CommandSought, cx: &mut Context<Self>) {
        match sought {
            CommandSought::Copied(command) => {
                let mut lines = command.lines().map(str::trim).filter(|l| !l.is_empty());
                let line = lines.next().unwrap_or_default();
                let mut shown: String = line.chars().take(SHOWN).collect();
                if shown.len() < line.len() {
                    shown.push('…');
                }
                self.hint(format!("Copied {shown}"), cx);
            }
            CommandSought::Missing => self.hint("No command in this chat", cx),
            CommandSought::Unread => self.hint(
                "chasmd isn't connected; earlier replies can't be searched.",
                cx,
            ),
        }
    }

    /// Asks chasmd for `session`'s debug info, to copy once it answers.
    pub(super) fn copy_debug_info(&mut self, session: SessionId, cx: &mut Context<Self>) {
        if !self.hub.read(cx).state().can_act() {
            return self.hint("chasmd isn't connected.", cx);
        }
        let what = FetchReq::SessionInfo { session };
        let this = cx.weak_entity();
        self.debug_info = Some(self.hub.update(cx, |hub, _| {
            hub.fetch_then(what, this, Self::debug_info_fetched)
        }));
    }

    /// Copies the debug info `req` asked for, if it is the one asked for
    /// last.
    fn debug_info_fetched(
        &mut self,
        req: FetchId,
        body: Result<FetchBody, FetchError>,
        cx: &mut Context<Self>,
    ) {
        if self.debug_info != Some(req) {
            return;
        }
        self.debug_info = None;
        match &body {
            Ok(FetchBody::SessionInfo { info }) => {
                cx.write_clipboard(
                    gpui::ClipboardKind::Standard,
                    ClipboardItem::new_string(info.to_lines()),
                );
                self.toast("Copied debug info", None, cx);
            }
            Ok(_) => self.hint("chasmd answered something else.", cx),
            Err(e) => self.hint(
                format!("Can't copy debug info: {}", crate::sheet::fetch_error(e)),
                cx,
            ),
        }
    }
}
