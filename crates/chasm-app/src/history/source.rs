//! A machine whose sessions History lists, and what it answered.

use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use gpui::{Context, Entity, SharedString, Task};

use chasm_protocol::{FetchId, FetchReq, HistoryCursor, HistoryFilter, HistoryHit, HistoryOrder};

use super::filter::Filters;
use super::{HistoryBrowser, Key, PAGE, key};
use crate::hosts::HostId;
use crate::sidebar::SidebarModel;
use crate::sync::SyncHub;

/// How long the others' rows wait for a machine's before showing without
/// them.
const PATIENCE: Duration = Duration::from_secs(1);

pub(super) type FetchFn = Box<dyn Fn(FetchReq, &mut Context<HistoryBrowser>) -> FetchId>;

/// A machine as the window knows it now.
pub struct Machine {
    pub host: HostId,
    pub name: SharedString,
    pub hub: Entity<SyncHub>,
    /// Every profile's rows.
    pub model: Rc<SidebarModel>,
    /// The profile shown on it; `None` without profiles.
    pub profile: Option<String>,
    pub connected: bool,
}

/// What the user asked, of every machine alike.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Question {
    pub query: String,
    pub filters: Filters,
    pub order: HistoryOrder,
    /// Every profile's sessions are wanted.
    pub everywhere: bool,
}

/// What a machine was asked with.
#[derive(Clone, Debug)]
pub(super) struct Asked {
    pub question: Question,
    pub filter: HistoryFilter,
}

pub(super) struct Source {
    pub host: HostId,
    pub name: SharedString,
    pub fetch: FetchFn,
    pub model: Rc<SidebarModel>,
    pub profile: Option<String>,
    pub connected: bool,
    /// The home directory in the paths of its sessions.
    pub home: Option<std::path::PathBuf>,
    /// Sessions deleted since its rows were last asked for, which answers
    /// read before then still hold.
    pub forgotten: HashSet<Key>,
    /// Its sessions loaded, for `shown`, in the order it gave them.
    pub hits: Vec<HistoryHit>,
    /// How many of them the list has.
    pub placed: usize,
    pub next: Option<HistoryCursor>,
    /// The request for the first page whose answer shows next.
    pub req: Option<FetchId>,
    /// The request for the page after `hits`.
    pub more: Option<FetchId>,
    /// Why the last page after `hits` didn't come; it isn't asked again
    /// by itself.
    pub more_failed: Option<String>,
    /// What its first page was asked with, as every page after it is.
    pub asked: Option<Asked>,
    /// What `hits` answer.
    pub shown: Option<Asked>,
    /// `req` is taking long.
    pub late: bool,
    /// A page took long or failed, so the others' rows went on without it;
    /// they stay when it comes.
    pub loose: bool,
    pub indexing: bool,
    pub error: Option<String>,
    /// Finds `req` or `more` late.
    wait: Option<Task<()>>,
}

impl Source {
    pub fn new(machine: Machine) -> Self {
        let Machine {
            host,
            name,
            hub,
            model,
            profile,
            connected,
        } = machine;
        let of = host.clone();
        let fetch: FetchFn = Box::new(move |what, cx| {
            let (me, of) = (cx.weak_entity(), of.clone());
            hub.update(cx, |hub, _| {
                hub.fetch_then(what, me, move |this, req, body, cx| {
                    this.fetched(&of, req, &body, cx)
                })
            })
        });
        let mut this = Self::with_fetch(host, name, fetch, model, profile);
        this.connected = connected;
        this
    }

    /// A connected machine sent its fetches through `fetch`; their answers
    /// come to [`HistoryBrowser::fetched`].
    pub fn with_fetch(
        host: HostId,
        name: SharedString,
        fetch: FetchFn,
        model: Rc<SidebarModel>,
        profile: Option<String>,
    ) -> Self {
        let home = match host.is_local() {
            true => crate::paths::home_dir(),
            false => Some(crate::paths::SERVER_HOME.into()),
        };
        Self {
            host,
            name,
            fetch,
            model,
            profile,
            connected: true,
            home,
            forgotten: HashSet::new(),
            hits: Vec::new(),
            placed: 0,
            next: None,
            req: None,
            more: None,
            more_failed: None,
            asked: None,
            shown: None,
            late: false,
            loose: false,
            indexing: false,
            error: None,
            wait: None,
        }
    }

    pub fn key(&self, hit: &HistoryHit) -> Key {
        key(&self.host, hit)
    }

    /// Its rows answer `question`.
    pub fn answers(&self, question: Option<&Question>) -> bool {
        self.shown.as_ref().map(|s| &s.question) == question
    }

    /// The list has all of its rows, or more pages to come.
    pub fn has_more(&self) -> bool {
        self.next.is_some() || self.placed < self.hits.len()
    }

    /// Whether a project of `profile` is listed: the profile shown's and
    /// those of none always, the others' while `everywhere`.
    pub fn lists(&self, profile: Option<&str>, everywhere: bool) -> bool {
        everywhere
            || profile.is_none()
            || self.profile.is_none()
            || profile == self.profile.as_deref()
    }

    /// What it was on its way to answer no longer matters.
    pub fn drop_requests(&mut self) {
        (self.req, self.more, self.wait) = (None, None, None);
        self.late = false;
    }

    /// Asks for the first page of what `question` finds.
    pub fn ask(&mut self, question: Question, cx: &mut Context<HistoryBrowser>) {
        self.drop_requests();
        self.forgotten.clear();
        let mut filter = (question.filters).request(&self.model, crate::sidebar::local_now());
        filter.profile = self.profile.clone().filter(|_| !question.everywhere);
        let asked = Asked { question, filter };
        self.req = Some(self.page(&asked, None, cx));
        self.asked = Some(asked);
    }

    /// Asks for the page after its rows, for what they were asked with,
    /// unless it's on its way or newer rows are.
    pub fn ask_more(&mut self, cx: &mut Context<HistoryBrowser>) {
        if self.more.is_some() || self.req.is_some() {
            return;
        }
        if let (Some(after), Some(shown)) = (self.next, self.shown.clone()) {
            self.more_failed = None;
            self.more = Some(self.page(&shown, Some(after), cx));
        }
    }

    fn page(
        &mut self,
        asked: &Asked,
        after: Option<HistoryCursor>,
        cx: &mut Context<HistoryBrowser>,
    ) -> FetchId {
        let req = FetchReq::BrowseHistory {
            query: asked.question.query.clone(),
            filter: asked.filter.clone(),
            after,
            limit: PAGE,
            order: asked.question.order,
        };
        let id = (self.fetch)(req, cx);
        let host = self.host.clone();
        self.wait = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PATIENCE).await;
            let _ = this.update(cx, |this, cx| this.late(&host, id, cx));
        }));
        id
    }
}
