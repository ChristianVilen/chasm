//! The client connection a `chasm` command talks to chasmd on: fetches,
//! snapshots, actions and followed topics share it, and every event it
//! hears updates the followed topics' views.

use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use chasm_client::{ChannelConnector, Client, Event, Events, Store, TopicHandle, View};
use chasm_core::channel::ChannelPaths;
use chasm_core::daemon;
use chasm_model::ActionId;
use chasm_protocol::{
    ActResult, Action, FetchBody, FetchError, FetchReq, Key, Row, ServerMsg, Topic, TopicSnapshot,
    WorktreeOpRow,
};

/// How long to wait for an answer that should come at once.
const TIMEOUT: Duration = Duration::from_secs(30);
/// How long to wait for a fetch's answer: some read a whole worktree.
const FETCH_TIMEOUT: Duration = Duration::from_secs(60);
/// How long to wait for a worktree operation's result: each hook may take
/// minutes, up to the config's `worktree.hook_timeout`.
const WORKTREE_TIMEOUT: Duration = Duration::from_secs(60 * 60);
/// How often a connection that failed checks whether a chasmd is starting.
const LOCK_POLL: Duration = Duration::from_millis(250);
/// How long a lost connection retries quietly before saying why it can't
/// connect: about what a restart of chasmd takes.
const RESTART_GRACE: Duration = Duration::from_secs(5);

/// How long to wait for `action`'s result.
fn act_timeout(action: &Action) -> Duration {
    match action {
        Action::CreateWorktree { .. }
        | Action::MoveSession { .. }
        | Action::RecreateWorktree { .. }
        | Action::RestoreWorktree { .. }
        | Action::RemoveWorktree { .. }
        | Action::RemoveMergedWorktree { .. }
        | Action::RemoveAnyway { .. }
        | Action::RetryWorktreeOp { .. }
        | Action::ContinueWorktreeOp { .. }
        | Action::RebaseWorktree { .. }
        | Action::Git { .. }
        | Action::MergeWorktree { .. }
        // An install or a base's first look at Xcode takes a while on a
        // busy Mac.
        | Action::Device(_) => WORKTREE_TIMEOUT,
        _ => TIMEOUT,
    }
}

pub struct Chasmd<'a> {
    paths: &'a ChannelPaths,
    client: Client,
    events: Events,
    store: Store,
    /// chasmd welcomed it once: a failure to connect since is a lost
    /// connection, retried quietly for [`RESTART_GRACE`].
    welcomed: bool,
    /// A failure to connect since the connection was lost, not told yet,
    /// and when it came.
    unheard: Option<(Instant, String)>,
}

impl<'a> Chasmd<'a> {
    /// Connects, waiting for chasmd's welcome. Once connecting has failed,
    /// fails as soon as no chasmd holds the channel's lock, so none is
    /// starting either.
    pub fn connect(paths: &'a ChannelPaths) -> Result<Self> {
        let config = crate::config(paths);
        let (client, events) = Client::start(config, ChannelConnector::new(paths.clone(), false));
        let mut chasmd = Self {
            paths,
            client,
            events,
            store: Store::new(),
            welcomed: false,
            unheard: None,
        };
        let end = Instant::now() + TIMEOUT;
        let mut failed = false;
        loop {
            // A failure repeated isn't told again, so the lock is looked at
            // every so often rather than on each.
            let step = (Instant::now() + LOCK_POLL).min(end);
            match chasmd.pump(Some(step), false, |e| match e {
                Event::Welcome { .. } => Some(true),
                Event::ConnectFailed(_) => Some(false),
                _ => None,
            })? {
                Stop::Found(true) => return Ok(chasmd),
                Stop::Found(false) => failed = true,
                Stop::Changed | Stop::Deadline => {}
            }
            if failed && daemon::lock_free(paths)? {
                bail!(
                    "chasmd isn't running on channel {}; start it with `chasm ctl start`",
                    paths.channel
                );
            }
            if Instant::now() >= end {
                bail!("no connection from chasmd on channel {}", paths.channel);
            }
        }
    }

    /// Fetches `what`.
    pub fn fetch(&mut self, what: FetchReq) -> Result<std::result::Result<FetchBody, FetchError>> {
        let req = self.client.fetch(what);
        self.until(
            Some(Instant::now() + FETCH_TIMEOUT),
            "fetch result",
            |e| match e {
                Event::Fetched { req: r, body } if *r == req => Some(body.clone()),
                _ => None,
            },
        )
    }

    /// The `Index` topic's rows, once chasmd has read every project's
    /// worktrees. Until then, just after it started, its sessions are in no
    /// worktree, so an agent's address would name nobody. If reading them
    /// takes longer than [`TIMEOUT`], the rows as they are.
    pub fn index(&mut self) -> Result<Vec<Row>> {
        let rows = self.index_now()?;
        if !rows.iter().any(worktrees_unread) {
            return Ok(rows);
        }
        let deadline = Some(Instant::now() + TIMEOUT);
        let index = self.follow(Topic::Index {});
        while !matches!(
            self.view(index),
            Some(View::Index(rows)) if !rows.values().any(worktrees_unread)
        ) {
            if !self.changed(deadline)? {
                break;
            }
        }
        self.client.unsubscribe(index);
        self.index_now()
    }

    fn index_now(&mut self) -> Result<Vec<Row>> {
        match self.snapshot(Topic::Index {})? {
            TopicSnapshot::Index { rows } => Ok(rows),
            other => bail!(crate::unexpected("Index snapshot", other)),
        }
    }

    /// The first full snapshot of `topic`.
    pub fn snapshot(&mut self, topic: Topic) -> Result<TopicSnapshot> {
        let handle = self.client.subscribe(topic.clone());
        let snapshot = self.until(
            Some(Instant::now() + TIMEOUT),
            &format!("{topic:?} snapshot"),
            |e| match e {
                Event::Topic {
                    handle: h,
                    msg: ServerMsg::Snapshot { body, .. },
                } if *h == handle && !matches!(body, TopicSnapshot::Building { .. }) => {
                    Some(body.clone())
                }
                _ => None,
            },
        );
        self.client.unsubscribe(handle);
        snapshot
    }

    /// Sends `action` and returns its result.
    pub fn act(&mut self, action: Action) -> Result<ActResult> {
        let id = chasm_client::new_action_id();
        self.act_with_id(id, action)
    }

    /// Sends `action` under `id` and returns its result.
    pub fn act_with_id(&mut self, id: ActionId, action: Action) -> Result<ActResult> {
        let retry = if let Action::RetryWorktreeOp { op, .. } = &action {
            Some(*op)
        } else {
            None
        };
        let manual = match &action {
            Action::RemoveWorktree {
                policy: chasm_protocol::RemovalPolicy::Manual { .. },
                ..
            } => Some(id),
            Action::RemoveAnyway { op, .. } => Some(*op),
            _ => None,
        };
        let timeout = act_timeout(&action);
        self.client.act_with_id(id, action);
        let result = self.until(
            Some(Instant::now() + timeout),
            &format!("result for action {id}"),
            |e| match e {
                Event::Ack { action_id, result } if *action_id == id => Some(result.clone()),
                Event::MergeWaiting {
                    action_id,
                    into,
                    ahead,
                } if *action_id == id => {
                    eprintln!("chasm: waiting to merge into {into} ({ahead} ahead)");
                    None
                }
                _ => None,
            },
        )?;
        if matches!(&result,ActResult::Rejected{reason:chasm_protocol::Rejection::WorktreeFailed(f)} if matches!(f.stage,chasm_protocol::WorktreeStage::Hook|chasm_protocol::WorktreeStage::Timeout))
            && let Some(op)=manual.or_else(||retry.filter(|op|{
                self.index().is_ok_and(|rows|rows.iter().any(|row|matches!(row,Row::WorktreeOp(r) if r.id==*op && r.attempt==id && r.kind==chasm_protocol::WorktreeOpKind::Remove)))
            })){

            eprintln!(
                "Retry with chasm ctl act retry-worktree-op {op} --attempt {id}\nFor manual removals only, remove anyway with chasm ctl act remove-anyway {op} --attempt {id}. External resources may remain."
            );
        }
        Ok(result)
    }

    /// Sends the worktree operation `action` and returns its result,
    /// calling `on_row` with its row each time it may have changed.
    pub fn act_worktree(
        &mut self,
        id: ActionId,
        action: Action,
        mut on_row: impl FnMut(&WorktreeOpRow),
    ) -> Result<ActResult> {
        let deadline = Instant::now() + act_timeout(&action);
        let index = self.follow(Topic::Index {});
        self.client.act_with_id(id, action);
        let result = loop {
            let stop = self.pump(Some(deadline), true, |e| match e {
                Event::Ack { action_id, result } if *action_id == id => Some(result.clone()),
                _ => None,
            })?;
            match stop {
                Stop::Found(result) => break result,
                Stop::Changed => {
                    if let Some(View::Index(rows)) = self.view(index)
                        && let Some(Row::WorktreeOp(op)) = rows.get(&Key::WorktreeOp { id })
                    {
                        on_row(op);
                    }
                }
                Stop::Deadline => bail!(
                    "no result for action {id} from chasmd on channel {}",
                    self.paths.channel
                ),
            }
        };
        self.client.unsubscribe(index);
        Ok(result)
    }

    /// Sends `action` under `id` and prints its result as a JSON line,
    /// `{"action_id": …, "result": …}`; `false` if it was rejected.
    pub fn send(&mut self, id: ActionId, action: Action) -> Result<bool> {
        let result = self.act_with_id(id, action)?;
        let rejected = matches!(result, ActResult::Rejected { .. });
        println!(
            "{}",
            serde_json::json!({ "action_id": id, "result": result })
        );
        Ok(!rejected)
    }

    /// Forgets action `id`, unanswered: it isn't sent again on reconnect.
    pub fn discard(&mut self, id: ActionId) {
        self.client.discard(id);
    }

    /// Follows `topic`: [`Self::view`] shows its state as events arrive.
    pub fn follow(&mut self, topic: Topic) -> TopicHandle {
        let handle = self.client.subscribe(topic.clone());
        self.store.track(handle, topic);
        handle
    }

    /// A followed topic's current state, once its snapshot arrived.
    pub fn view(&self, handle: TopicHandle) -> Option<&View> {
        self.store
            .get(handle)
            .filter(|s| s.is_current())
            .map(|s| &s.view)
    }

    /// Takes events until one changes a followed topic or `deadline`
    /// passes; `false` on the deadline.
    pub fn changed(&mut self, deadline: Option<Instant>) -> Result<bool> {
        Ok(match self.pump(deadline, true, |_| None::<()>)? {
            Stop::Found(()) | Stop::Changed => true,
            Stop::Deadline => false,
        })
    }

    /// Takes events, applying each to the followed topics, until `want`
    /// picks one, failing at `deadline`.
    fn until<T>(
        &mut self,
        deadline: Option<Instant>,
        what: &str,
        want: impl FnMut(&Event) -> Option<T>,
    ) -> Result<T> {
        match self.pump(deadline, false, want)? {
            Stop::Found(found) => Ok(found),
            Stop::Changed | Stop::Deadline => {
                bail!("no {what} from chasmd on channel {}", self.paths.channel)
            }
        }
    }

    /// Takes events, applying each to the followed topics, until `want`
    /// picks one, `deadline` passes, or, with `on_change`, a followed
    /// topic changed.
    fn pump<T>(
        &mut self,
        deadline: Option<Instant>,
        on_change: bool,
        mut want: impl FnMut(&Event) -> Option<T>,
    ) -> Result<Stop<T>> {
        loop {
            let tell = self.unheard.as_ref().map(|(at, _)| *at + RESTART_GRACE);
            let wake = match (deadline, tell) {
                (Some(d), Some(t)) => Some(d.min(t)),
                (d, t) => d.or(t),
            };
            let event = match wake {
                Some(wake) => {
                    let left = wake.saturating_duration_since(Instant::now());
                    match self.events.recv_timeout(left) {
                        Ok(event) => event,
                        Err(_) if deadline.is_some_and(|d| Instant::now() >= d) => {
                            return Ok(Stop::Deadline);
                        }
                        Err(_) => {
                            if let Some((_, e)) = self.unheard.take() {
                                eprintln!("chasm: cannot connect: {e}; still trying");
                            }
                            continue;
                        }
                    }
                }
                None => match self.events.recv() {
                    Some(event) => event,
                    None => bail!("the connection to chasmd closed"),
                },
            };
            match &event {
                Event::Welcome { .. } => {
                    self.welcomed = true;
                    self.unheard = None;
                }
                // Lost, maybe to a restart: quiet until it lasts.
                Event::ConnectFailed(e) if self.welcomed => {
                    self.unheard
                        .get_or_insert_with(|| (Instant::now(), e.clone()));
                }
                _ => {}
            }
            if !matches!(event, Event::ConnectFailed(_)) || !self.welcomed {
                crate::connection_event(&event)?;
            }
            let found = want(&event);
            let changed = match self.store.apply(event) {
                Ok(chasm_client::Applied::Changed(_)) => true,
                Ok(_) => false,
                Err(desync) => {
                    self.client.resync(desync.handle, desync.sub);
                    false
                }
            };
            if let Some(found) = found {
                return Ok(Stop::Found(found));
            }
            if on_change && changed {
                return Ok(Stop::Changed);
            }
        }
    }
}

fn worktrees_unread(row: &Row) -> bool {
    matches!(row, Row::Project(p) if p.worktrees_unread)
}

enum Stop<T> {
    Found(T),
    Changed,
    Deadline,
}
