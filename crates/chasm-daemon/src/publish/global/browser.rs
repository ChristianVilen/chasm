use super::*;

impl Actor {
    /// Sends the app what `msg` makes of the call's number, and has its
    /// answer go to `reply`. The app answers every call, if late; an entry
    /// whose asker gave up waits for that answer or the app to go.
    pub(super) fn ask_app(
        &mut self,
        session: SessionId,
        reply: Sender<Result<chasm_protocol::BrowserReply, String>>,
        msg: impl FnOnce(u64) -> ServerMsg,
    ) {
        self.next_browser_call += 1;
        let call = self.next_browser_call;
        let sent = self.app_for(session).and_then(|app| {
            (app.push_global(msg(call)).then_some(app.id)).ok_or("the Chasm app disconnected")
        });
        match sent {
            Ok(app) => {
                self.browser_calls.insert(call, (app, reply));
            }
            Err(e) => {
                let _ = reply.send(Err(e.into()));
            }
        }
    }

    /// The app that shows `session`'s browser: the channel's, when the
    /// session is a main chat it can show.
    fn app_for(&self, session: SessionId) -> Result<&Arc<Conn>, &'static str> {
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
            .ok_or(
                "no Chasm app is connected, so no browser can show the page. Test it another \
                 way, such as with curl or a headless browser",
            )
    }
}
