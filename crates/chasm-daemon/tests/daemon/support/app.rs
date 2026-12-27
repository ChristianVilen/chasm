//! A client acting on a chasmd as the app does.

use std::time::{Duration, Instant};

use chasm_client::{ChannelConnector, Client, Config, Event, Events, Store, TopicHandle, View};
use chasm_model::{ActionId, SessionId};
use chasm_protocol::{ActResult, Action, ClientKind, LiveSnapshot, Row, SessionSummary, Topic};

use super::TIMEOUT;
use super::live::Live;

/// A client acting on a chasmd, keeping the topics it subscribed to.
pub struct App {
    pub client: Client,
    pub events: Events,
    pub store: Store,
    /// The terminal notifications chasmd told, in order: terminal, title
    /// and body.
    pub notices: Vec<(chasm_model::TerminalId, String, String)>,
    /// The sessions whose attention causes chasmd raised, in order.
    pub raised: Vec<SessionId>,
    /// chasmd welcomed the client.
    welcomed: bool,
}

impl App {
    /// An `App` client. It reconnects by itself, and chasmd refuses a second
    /// one while it is connected, so drop it before restarting chasmd if
    /// another is to connect afterwards.
    pub fn new(live: &Live) -> Self {
        Self::with_kind(live, ClientKind::App)
    }

    /// A client of `kind`; chasmd takes one `App` at a time and any number
    /// of `Ctl`s.
    pub fn with_kind(live: &Live, kind: ClientKind) -> Self {
        let paths = &live.env.paths;
        let (client, events) = Client::start(
            Config {
                channel: paths.channel.to_string(),
                kind,
                build_id: chasm_build::BUILD_ID.to_owned(),
                build_seq: chasm_build::BUILD_SEQ,
            },
            ChannelConnector::new(paths.clone(), false),
        );
        Self {
            client,
            events,
            store: Store::new(),
            notices: Vec::new(),
            raised: Vec::new(),
            welcomed: false,
        }
    }

    pub fn subscribe(&mut self, topic: Topic) -> TopicHandle {
        let handle = self.client.subscribe(topic.clone());
        self.store.track(handle, topic);
        handle
    }

    pub fn summary(&self, handle: TopicHandle, session: SessionId) -> Option<SessionSummary> {
        match &self.store.get(handle)?.view {
            View::Index(rows) => rows.values().find_map(|row| match row {
                Row::Session(s) if s.id == session => Some(s.clone()),
                _ => None,
            }),
            _ => None,
        }
    }

    /// The items a timeline subscription shows, in order.
    pub fn rows(&self, handle: TopicHandle) -> Option<Vec<chasm_model::Item>> {
        match &self.store.get(handle)?.view {
            View::Timeline(view) => Some(view.rows.values().map(|r| r.item.clone()).collect()),
            _ => None,
        }
    }

    pub fn live(&self, handle: TopicHandle) -> Option<LiveSnapshot> {
        match &self.store.get(handle)?.view {
            View::Live(live) => live.as_deref().cloned(),
            _ => None,
        }
    }

    /// Acts under `id` and returns its result, applying every event
    /// before it.
    pub fn act_as(&mut self, id: ActionId, action: Action) -> ActResult {
        self.client.act_with_id(id, action);
        self.ack(id)
    }

    /// Applies events until `id`'s `Ack` and returns its result.
    pub fn ack(&mut self, id: ActionId) -> ActResult {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let event = self.events.recv_timeout(left).expect("an ack");
            self.apply(event.clone());
            if let Event::Ack { action_id, result } = event
                && action_id == id
            {
                return result;
            }
        }
    }

    /// Applies events until each of `ids` has its `Ack`, in whatever order
    /// they come, and returns their results in the order of `ids`.
    pub fn acks<const N: usize>(&mut self, ids: [ActionId; N]) -> [ActResult; N] {
        let deadline = Instant::now() + TIMEOUT;
        let mut results = [const { None }; N];
        while results.iter().any(Option::is_none) {
            let left = deadline.saturating_duration_since(Instant::now());
            let event = self.events.recv_timeout(left).expect("every ack");
            self.apply(event.clone());
            if let Event::Ack { action_id, result } = event
                && let Some(at) = ids.iter().position(|id| *id == action_id)
            {
                results[at] = Some(result);
            }
        }
        results.map(|r| r.expect("acked"))
    }

    pub fn act(&mut self, action: Action) -> ActResult {
        self.act_as(chasm_client::new_action_id(), action)
    }

    /// Acts and returns its result, calling `each` with the store after
    /// every event applied before its `Ack`, as an app that draws between
    /// any two of them would see it.
    pub fn act_each(&mut self, action: Action, mut each: impl FnMut(&Self)) -> ActResult {
        let id = chasm_client::new_action_id();
        self.client.act_with_id(id, action);
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let event = self.events.recv_timeout(left).expect("an ack");
            self.apply(event.clone());
            each(self);
            if let Event::Ack { action_id, result } = event
                && action_id == id
            {
                return result;
            }
        }
    }

    /// Fetches `what` and returns its answer, applying every event before
    /// it.
    pub fn fetch(
        &mut self,
        what: chasm_protocol::FetchReq,
    ) -> Result<chasm_protocol::FetchBody, chasm_protocol::FetchError> {
        let req = self.ask(what);
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let event = self.events.recv_timeout(left).expect("a fetch result");
            self.apply(event.clone());
            if let Event::Fetched { req: r, body } = event
                && r == req
            {
                return body;
            }
        }
    }

    /// Sends every fetch of `whats` at once and returns their answers in
    /// the same order, applying every event before the last.
    pub fn fetch_all(
        &mut self,
        whats: Vec<chasm_protocol::FetchReq>,
    ) -> Vec<Result<chasm_protocol::FetchBody, chasm_protocol::FetchError>> {
        let reqs: Vec<_> = whats.into_iter().map(|w| self.ask(w)).collect();
        self.answers(&reqs)
    }

    /// Sends the fetch `what`, for [`Self::answers`] to wait for. A client
    /// keeps an action until it is connected but fails a fetch at once, so
    /// this waits for chasmd's first welcome.
    pub fn ask(&mut self, what: chasm_protocol::FetchReq) -> chasm_protocol::FetchId {
        self.wait("chasmd's welcome", |app| app.welcomed);
        self.client.fetch(what)
    }

    /// The answers to the fetches `reqs` asked, in the same order,
    /// applying every event before the last.
    pub fn answers(
        &mut self,
        reqs: &[chasm_protocol::FetchId],
    ) -> Vec<Result<chasm_protocol::FetchBody, chasm_protocol::FetchError>> {
        let mut answers: Vec<Option<_>> = vec![None; reqs.len()];
        let deadline = Instant::now() + TIMEOUT;
        while answers.iter().any(Option::is_none) {
            let left = deadline.saturating_duration_since(Instant::now());
            let event = self.events.recv_timeout(left).expect("fetch results");
            self.apply(event.clone());
            if let Event::Fetched { req, body } = event
                && let Some(at) = reqs.iter().position(|r| *r == req)
            {
                answers[at] = Some(body);
            }
        }
        answers.into_iter().map(Option::unwrap).collect()
    }

    fn apply(&mut self, event: Event) {
        if let Event::TerminalNotice {
            terminal,
            title,
            body,
        } = &event
        {
            self.notices.push((*terminal, title.clone(), body.clone()));
        }
        if let Event::Attention { session, .. } = &event {
            self.raised.push(*session);
        }
        self.welcomed |= matches!(event, Event::Welcome { .. });
        let _ = self.store.apply(event);
    }

    /// Waits until `session`'s turn has started and `index` shows its
    /// clock. Its row works from the send on, before the turn shows.
    pub fn wait_turn(&mut self, live: &Live, index: TopicHandle, session: SessionId) {
        use chasm_model::TurnState;
        use chasm_protocol::{SessionStatus, TurnClock};
        let id = session.to_string();
        self.wait("the turn's working clock", |app| {
            let TurnState::Running { since_ms, .. } = live.live_state(&id).turn else {
                return false;
            };
            app.summary(index, session).is_some_and(|s| {
                s.status == SessionStatus::Working {}
                    && matches!(s.clock, Some(TurnClock::Working { since_ms: at, .. }) if at == since_ms)
            })
        });
    }

    /// Applies events until `cond` holds of the store.
    pub fn wait(&mut self, what: &str, cond: impl FnMut(&Self) -> bool) {
        assert!(
            self.holds_within(TIMEOUT, cond),
            "timed out waiting for {what}"
        );
    }

    /// Applies events until `cond` holds of the store, for up to `limit`.
    /// Whether it came to hold.
    pub fn holds_within(&mut self, limit: Duration, mut cond: impl FnMut(&Self) -> bool) -> bool {
        let deadline = Instant::now() + limit;
        while !cond(self) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            if let Ok(event) = self
                .events
                .recv_timeout(left.min(Duration::from_millis(100)))
            {
                self.apply(event);
            }
        }
        true
    }
}
