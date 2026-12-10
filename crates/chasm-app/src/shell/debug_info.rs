//! Copying a session's debug info: what chasmd knows of it for a bug
//! report, as `chasm ctl session info` prints it.

use chasm_model::SessionId;
use chasm_protocol::{FetchBody, FetchError, FetchId, FetchReq};
use gpui::{ClipboardItem, Context};

use super::Shell;

impl Shell {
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
                cx.write_to_clipboard(ClipboardItem::new_string(info.to_lines()));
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
