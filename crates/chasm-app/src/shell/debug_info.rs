//! Copying a session's debug info: what chasmd knows of it for a bug
//! report, as `chasm ctl session info` prints it.

use chasm_model::SessionId;
use chasm_protocol::{FetchBody, FetchReq};
use gpui::{ClipboardItem, Context};

use super::Shell;
use crate::sync::Fetched;

impl Shell {
    /// Asks chasmd for `session`'s debug info, to copy once it answers.
    pub(super) fn copy_debug_info(&mut self, session: SessionId, cx: &mut Context<Self>) {
        if !self.hub.read(cx).state().can_act() {
            return self.hint("chasmd isn't connected.", cx);
        }
        let what = FetchReq::SessionInfo { session };
        self.debug_info = Some(self.hub.update(cx, |hub, _| hub.fetch(what)));
    }

    /// Copies the debug info asked for last, when it is `fetched`.
    pub(super) fn debug_info_fetched(&mut self, fetched: &Fetched, cx: &mut Context<Self>) {
        if self.debug_info != Some(fetched.req) {
            return;
        }
        self.debug_info = None;
        match &fetched.body {
            Ok(FetchBody::SessionInfo { info }) => {
                cx.write_to_clipboard(ClipboardItem::new_string(info.to_lines()));
                self.hint("Copied debug info", cx);
            }
            Ok(_) => self.hint("chasmd answered something else.", cx),
            Err(e) => self.hint(
                format!(
                    "Can't copy debug info: {}",
                    crate::remove_worktree::fetch_error(e)
                ),
                cx,
            ),
        }
    }
}
