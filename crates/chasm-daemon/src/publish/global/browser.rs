use super::*;

impl Actor {
    pub(super) fn open_browser(
        &self,
        open: chasm_protocol::OpenBrowser,
    ) -> Result<(), &'static str> {
        let app = self.app_for(open.session)?;
        if !app.push_global(ServerMsg::OpenBrowser(open)) {
            return Err("the chasm app disconnected");
        }
        Ok(())
    }

    /// The app that shows `session`'s browser: the channel's, when the
    /// session is a main chat it can show.
    pub(super) fn app_for(&self, session: SessionId) -> Result<&Arc<Conn>, &'static str> {
        let session = self
            .index
            .sessions
            .get(&session)
            .ok_or("unknown browser session")?;
        if session.side_chat_of.is_some()
            || matches!(
                session.disposition,
                Some(chasm_protocol::Disposition::Archived { .. })
            )
            || !self.index.known.contains(&session.profile)
        {
            return Err("the session has no available main chat");
        }
        self.welcomed
            .values()
            .find(|c| c.is_app() && !c.is_closed())
            .ok_or("open the chasm app on this channel first")
    }
}
