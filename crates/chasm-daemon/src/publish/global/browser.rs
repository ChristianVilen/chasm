use super::*;

type Answer = Result<chasm_protocol::BrowserReply, String>;

/// What the app was asked and hasn't answered.
pub(super) struct Asked {
    app: ConnId,
    /// Whose leaving ends it.
    caller: Option<ConnId>,
    reply: Sender<Answer>,
}

impl Actor {
    /// Sends the app what `msg` makes of the call's number, and has its
    /// answer go to `reply`. The app answers every call, if late; an entry
    /// whose asker gave up waits for that answer or for either to go.
    pub(super) fn ask_app(
        &mut self,
        session: SessionId,
        caller: Option<&Conn>,
        reply: Sender<Answer>,
        msg: impl FnOnce(u64) -> ServerMsg,
    ) {
        // It left before its call got here, so nothing would end it.
        if caller.is_some_and(Conn::is_closed) {
            return;
        }
        self.next_browser_call += 1;
        let call = self.next_browser_call;
        let sent = self.app_for(session).and_then(|app| {
            (app.push_global(msg(call)).then_some(app.id)).ok_or("the Chasm app disconnected")
        });
        match sent {
            Ok(app) => {
                let caller = caller.map(|c| c.id);
                self.browser_calls
                    .insert(call, Asked { app, caller, reply });
            }
            Err(e) => {
                let _ = reply.send(Err(e.into()));
            }
        }
    }

    /// Passes on what the app on `conn` answered to `call`.
    pub(super) fn app_answered(&mut self, conn: ConnId, call: u64, result: Answer) {
        if self.browser_calls.get(&call).is_some_and(|a| a.app == conn)
            && let Some(asked) = self.browser_calls.remove(&call)
        {
            let _ = asked.reply.send(result);
        }
    }

    /// Forgets the calls of a connection that closed: those the app on it
    /// won't answer any more, and those nobody waits for, which the app is
    /// told of.
    pub(super) fn end_browser_calls(&mut self, closed: ConnId) {
        let welcomed = &self.welcomed;
        self.browser_calls.retain(|&call, asked| {
            let left = asked.caller == Some(closed);
            if left && let Some(app) = welcomed.get(&asked.app) {
                app.push_global(ServerMsg::BrowserCallEnded { call });
            }
            !left && asked.app != closed
        });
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
