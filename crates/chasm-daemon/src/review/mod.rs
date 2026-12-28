//! The open review threads of the pull requests of worktree branches, read
//! from GitHub with `gh` and served as the `PullReview` topic with what the
//! user did with each ([`marks`]).
//!
//! One thread owns them. It learns which pull request a worktree's branch
//! has from the poller ([`crate::publish::pr`]), which looks more often for
//! those on screen, and reads its threads only
//! while a connection holds the topic: when one starts to, when an app
//! window becomes active, when the poller sees the pull request changed, and
//! when asked to. `gh` runs on a thread of its own, so nothing waits for it.
//! A read that fails leaves the last good one in place beside the failure,
//! and is tried again after a while ([`patience`]). So is the poller's
//! search for the pull request, if that is what failed.
//!
//! A review is read apart for each profile whose accounts see it: which
//! comments are the user's own depends on the account.
//!
//! Where the threads are in the worktree's files is git's to tell, without
//! GitHub ([`place`]), but for commits the repository lacks ([`fetching`]).

mod fetching;
pub(crate) mod marks;
#[cfg(test)]
mod tests;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::mem::discriminant;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::{Duration, Instant};

use chasm_catalog::Tools;
use chasm_catalog::github::{self, GhError, threads};
use chasm_catalog::placing::{self, Lost, Spot, Versions};
use chasm_model::SessionId;
use chasm_protocol::{
    Action, Place, PlacedThread, PrState, ProjectId, PullRef, PullRequest, PullReview,
    ReviewComment, ReviewFailure, ReviewSide, ReviewThread, ReviewedAt, SubId, ThreadLines,
    ThreadOn, ThreadSpot, TopicSnapshot, Unplaced, WorktreeRef,
};
use rusqlite::Connection;

use crate::Shared;
use crate::publish::out::{Conn, ConnId};
use crate::publish::pr;

/// A review read this recently isn't read again for being opened. What
/// changes meanwhile, the poller tells or the user asks for.
const OPENED: Duration = Duration::from_secs(60);
/// A review read this recently isn't read again as the user comes back to
/// the window, perhaps from GitHub.
const RETURNED: Duration = Duration::from_secs(5);
/// How long an action waits for the thread to show what it did.
const SHOWN: Duration = Duration::from_secs(5);

/// What the thread is told.
pub enum Msg {
    Subscribe {
        conn: Arc<Conn>,
        sub: SubId,
        worktree: WorktreeRef,
    },
    Unsubscribe {
        conn: ConnId,
        sub: SubId,
    },
    Closed(ConnId),
    /// The pull requests of a project's worktrees, by path, as last found,
    /// or why it isn't known whether there is one.
    Pulls {
        project: ProjectId,
        pulls: Vec<(String, Result<Option<PullRequest>, GhError>)>,
    },
    /// An app window became active.
    Focused,
    /// The user asks for the review of the worktree's pull request again.
    Read(WorktreeRef),
    /// Something was recorded of a thread. `done` is dropped once it shows.
    Marked {
        done: Sender<()>,
    },
    /// The queue or the outbox of `session` may have moved.
    Session(SessionId),
    /// `gh` is done.
    Answer {
        of: Seen,
        answer: Result<threads::Review, ReviewFailure>,
    },
    /// Fetching commits into the project's repository is over, or may be
    /// tried again.
    Fetched(ProjectId),
}

/// The thread, as the rest of chasmd talks to it.
pub(crate) struct Reviews(Sender<Msg>, fetching::Fetches);

impl Reviews {
    pub fn channel() -> (Self, Receiver<Msg>) {
        let (tx, rx) = mpsc::channel();
        (Self(tx, fetching::Fetches::default()), rx)
    }

    pub fn tell(&self, msg: Msg) {
        let _ = self.0.send(msg);
    }

    /// Returns once what was recorded of the threads shows.
    pub fn marked(&self) {
        let (done, shown) = mpsc::channel();
        self.tell(Msg::Marked { done });
        // Nothing is sent: the sender goes with the message.
        let _ = shown.recv_timeout(SHOWN);
    }
}

/// Carries out `ReadReview`.
pub(crate) fn read(shared: &Shared, action: &Action) {
    let Action::ReadReview { worktree } = action else {
        unreachable!("only ReadReview comes here");
    };
    if shared.reviews().1.retry(&worktree.project) {
        let project = worktree.project.clone();
        shared.reviews().tell(Msg::Fetched(project));
    }
    shared.reviews().tell(Msg::Read(worktree.clone()));
}

/// Starts the thread, which takes the messages sent to `rx`.
pub(crate) fn spawn(shared: Weak<Shared>, db: Connection, rx: Receiver<Msg>) -> Result<(), String> {
    let mut worker = Worker {
        shared,
        db,
        tools: Tools::inherit(),
        gh: pr::gh_bin(),
        subs: Vec::new(),
        pulls: HashMap::new(),
        reviews: HashMap::new(),
        fetched: HashMap::new(),
        watched: HashSet::new(),
    };
    thread::Builder::new()
        .name("chasmd-reviews".into())
        .spawn(move || {
            loop {
                let msg = match worker.next_retry() {
                    Some(at) => rx.recv_timeout(at.saturating_duration_since(Instant::now())),
                    None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
                };
                let msg = match msg {
                    Ok(msg) => Some(msg),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                };
                // Held until what it told of is published.
                let mut done: Vec<_> = msg.into_iter().map(|msg| worker.handle(msg)).collect();
                while let Ok(msg) = rx.try_recv() {
                    done.push(worker.handle(msg));
                }
                worker.retry();
                worker.publish();
                worker.tell_watched();
            }
        })
        .map(drop)
        .map_err(|e| e.to_string())
}

struct Sub {
    conn: Arc<Conn>,
    id: SubId,
    worktree: WorktreeRef,
    /// What it was told last; `None` until the worktree's pull request is
    /// known, or that it has none.
    told: Option<PullReview>,
}

/// `pr` is merged or closed.
fn is_over(pr: &PullRequest) -> bool {
    !matches!(pr.state, PrState::Open | PrState::Draft)
}

/// Where `pr` is.
fn at(pr: &PullRequest) -> Option<PullRef> {
    let mut parts = pr.url.strip_prefix("https://")?.split('/');
    let mut next = || parts.next().map(str::to_lowercase);
    Some(PullRef {
        host: next()?,
        owner: next()?,
        name: next()?,
        number: pr.number,
    })
}

/// An open pull request as the poller knows it.
#[derive(Clone, PartialEq, Eq)]
struct Pull {
    at: PullRef,
    updated_ms: Option<i64>,
}

impl Pull {
    fn of(pr: &PullRequest) -> Option<Self> {
        if is_over(pr) {
            return None;
        }
        Some(Self {
            at: at(pr)?,
            updated_ms: pr.updated_ms,
        })
    }
}

/// A pull request as the accounts of a profile see it, by the profile's ID.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Seen {
    profile: String,
    pull: PullRef,
}

/// Why something couldn't be read, and when it is tried again.
struct Failed {
    why: ReviewFailure,
    /// How often it failed so in a row.
    times: u32,
    again: Instant,
}

impl Failed {
    /// It failed for `why`, after `last` or for the first time.
    fn after(last: Option<Self>, why: ReviewFailure) -> Self {
        let same = |last: &Self| discriminant(&last.why) == discriminant(&why);
        let times = last.filter(same).map_or(0, |last| last.times) + 1;
        let again = Instant::now() + patience(&why, times, crate::now_ms());
        Self { why, times, again }
    }
}

/// How long until what failed for `why`, `times` in a row, is tried again:
/// what the user mends, or the network, soon, as `gh` finds that out without
/// GitHub; a rate limit once it ends; the rest with more and more patience.
fn patience(why: &ReviewFailure, times: u32, now_ms: i64) -> Duration {
    let (first, most) = match why {
        ReviewFailure::NoGh {} | ReviewFailure::SignedOut { .. } | ReviewFailure::Offline {} => {
            (15, 60)
        }
        ReviewFailure::RateLimited {
            until_ms: Some(until),
        } => return Duration::from_millis((until - now_ms).clamp(5_000, 3_600_000) as u64),
        _ => (60, 15 * 60),
    };
    let secs = (first << (times.max(1) - 1).min(10)).min(most);
    pr::scaled(Duration::from_secs(secs))
}

/// Why a review is read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Why {
    /// It is opened.
    Opened,
    /// It is opened by an app that hasn't had it yet, which just started or
    /// was away.
    Started,
    /// The user came back to the window.
    Returned,
    /// It changed, or is due after a failure.
    Due,
    /// The user asks for it.
    Asked,
}

/// Whether what was `tried` last then, and `failed` if it did, was tried too
/// short ago to try it again for `why`.
fn recent(why: Why, failed: Option<&Failed>, tried: Option<Instant>) -> bool {
    let within = |time| tried.is_some_and(|at| at.elapsed() < pr::scaled(time));
    match (why, failed) {
        (Why::Asked, _) => false,
        // GitHub would only say so again.
        (_, Some(failed)) if matches!(failed.why, ReviewFailure::RateLimited { .. }) => {
            failed.again > Instant::now()
        }
        (Why::Due | Why::Started, _) => false,
        (Why::Opened, Some(failed)) => failed.again > Instant::now(),
        (Why::Opened, None) => within(OPENED),
        (Why::Returned, _) => within(RETURNED),
    }
}

/// What the poller knows of a worktree.
#[derive(Default)]
struct Found {
    /// The profile whose accounts see its pull request.
    profile: String,
    /// Its open pull request.
    pull: Option<Pull>,
    /// It isn't known whether it has one.
    failed: Option<Failed>,
    /// The poller was asked to look again.
    looking: bool,
    /// When it was asked last.
    tried: Option<Instant>,
}

impl Found {
    fn seen(&self) -> Option<Seen> {
        Some(Seen {
            profile: self.profile.clone(),
            pull: self.pull.as_ref()?.at.clone(),
        })
    }
}

/// What is known of a pull request's review.
#[derive(Default)]
struct Known {
    read: Option<(threads::Review, i64)>,
    failed: Option<Failed>,
    /// `gh` is asked.
    reading: bool,
    /// The pull request's last change when it was asked, or that it told of.
    asked_for: Option<i64>,
    /// It changed after that.
    again: bool,
    tried: Option<Instant>,
    /// The connection it was opened over last.
    opened_by: Option<ConnId>,
    /// What was done with them, oldest first.
    marks: Vec<marks::Mark>,
}

struct Worker {
    shared: Weak<Shared>,
    db: Connection,
    tools: Tools,
    gh: std::path::PathBuf,
    subs: Vec<Sub>,
    pulls: HashMap<WorktreeRef, Found>,
    reviews: HashMap<Seen, Known>,
    /// How often [`Msg::Fetched`] came, by project.
    fetched: HashMap<ProjectId, u32>,
    /// The worktrees looked at, as the poller was told last.
    watched: HashSet<WorktreeRef>,
}

impl Worker {
    fn handle(&mut self, msg: Msg) -> Option<Sender<()>> {
        match msg {
            Msg::Subscribe {
                conn,
                sub,
                worktree,
            } => {
                self.subs.push(Sub {
                    conn,
                    id: sub,
                    worktree: worktree.clone(),
                    told: None,
                });
                self.look_at(&worktree, Why::Opened);
            }
            Msg::Unsubscribe { conn, sub } => {
                self.subs.retain(|s| {
                    let gone = s.conn.id == conn && s.id == sub;
                    if gone {
                        s.conn.unsubscribe(sub);
                    }
                    !gone
                });
            }
            Msg::Closed(conn) => self.subs.retain(|s| s.conn.id != conn),
            Msg::Pulls { project, pulls } => {
                let profile = self.profile(&project);
                for (path, answer) in pulls {
                    let project = project.clone();
                    let worktree = WorktreeRef { project, path };
                    let mut was = self.pulls.remove(&worktree).unwrap_or_default();
                    let mut found = Found {
                        profile: profile.clone(),
                        tried: was.tried,
                        ..Found::default()
                    };
                    match answer {
                        Ok(pr) => found.pull = pr.as_ref().and_then(Pull::of),
                        // Told again without having been tried again.
                        Err(e)
                            if !was.looking
                                && (was.failed.as_ref()).is_some_and(|f| f.why == failure(&e)) =>
                        {
                            found.failed = was.failed.take();
                        }
                        Err(e) => {
                            found.failed = Some(Failed::after(was.failed.take(), failure(&e)))
                        }
                    }
                    let other = found.seen() != was.seen();
                    self.pulls.insert(worktree.clone(), found);
                    if self.watched(&worktree) {
                        match other {
                            true => self.look_at(&worktree, Why::Opened),
                            false => self.changed(&worktree),
                        }
                    }
                }
            }
            Msg::Focused => {
                let shown: Vec<_> = self.subs.iter().map(|s| s.worktree.clone()).collect();
                for worktree in shown {
                    self.look_at(&worktree, Why::Returned);
                }
            }
            Msg::Read(worktree) => self.look_at(&worktree, Why::Asked),
            Msg::Marked { done } => {
                self.reload_marks(|_| true);
                return Some(done);
            }
            Msg::Session(session) => {
                self.reload_marks(|known| known.marks.iter().any(|m| m.session() == Some(session)));
            }
            Msg::Answer { of, answer } => self.answered(of, answer),
            Msg::Fetched(project) => *self.fetched.entry(project).or_default() += 1,
        }
        None
    }

    /// Tells the poller which worktrees are looked at, if others are.
    fn tell_watched(&mut self) {
        let watched: HashSet<_> = self.subs.iter().map(|s| s.worktree.clone()).collect();
        if watched != self.watched
            && let Some(shared) = self.shared.upgrade()
        {
            shared.watch_pulls(watched.clone());
            self.watched = watched;
        }
    }

    fn watched(&self, worktree: &WorktreeRef) -> bool {
        self.subs.iter().any(|s| s.worktree == *worktree)
    }

    /// The profile of `project`, by ID.
    fn profile(&self, project: &ProjectId) -> String {
        let shared = self.shared.upgrade();
        shared
            .and_then(|shared| {
                let config = shared.settings.config();
                crate::profile::of_project_in(&self.db, &config, project).ok()
            })
            .map(|profile| profile.id)
            .unwrap_or_default()
    }

    /// The poller told of `worktree`, which is looked at: reads its review
    /// if its pull request changed since.
    fn changed(&mut self, worktree: &WorktreeRef) {
        let Some(found) = self.pulls.get(worktree) else {
            return;
        };
        let updated = found.pull.as_ref().and_then(|p| p.updated_ms);
        let Some(known) = found.seen().and_then(|of| self.reviews.get_mut(&of)) else {
            return;
        };
        if updated > known.asked_for {
            match known.reading {
                true => known.again = true,
                false => self.look_at(worktree, Why::Due),
            }
        }
    }

    /// Reads the review of `worktree`'s pull request, unless that was done
    /// too short ago for `why`, or has the poller look for the pull request
    /// if it couldn't or the user asks.
    fn look_at(&mut self, worktree: &WorktreeRef, why: Why) {
        let (Some(found), Some(shared)) = (self.pulls.get_mut(worktree), self.shared.upgrade())
        else {
            return;
        };
        let Some(of) = found.seen() else {
            // One can have been opened since the poller looked.
            let due = (found.failed.is_some() || why == Why::Asked)
                && !recent(why, found.failed.as_ref(), found.tried);
            if due && !std::mem::replace(&mut found.looking, true) {
                found.tried = Some(Instant::now());
                shared.look_for_pull(worktree.clone());
            }
            return;
        };
        let updated = found.pull.as_ref().and_then(|p| p.updated_ms);
        let db = &self.db;
        let known = self.reviews.entry(of.clone()).or_insert_with(|| Known {
            marks: logged(marks::of(db, &of.pull)).unwrap_or_default(),
            ..Known::default()
        });
        let conn = self.subs.iter().rfind(|s| s.worktree == *worktree);
        let conn = conn.map(|s| s.conn.id);
        let why = match why {
            Why::Opened if known.opened_by != conn => {
                known.opened_by = conn;
                Why::Started
            }
            why => why,
        };
        // Changes are told of only while it is watched.
        let news = why == Why::Opened && known.failed.is_none() && updated > known.asked_for;
        let recent = !news && recent(why, known.failed.as_ref(), known.tried);
        if recent {
            return;
        }
        if known.reading {
            // The user may have changed what was read of it already.
            known.again |= matches!(why, Why::Asked | Why::Returned);
            return;
        }
        known.tried = Some(Instant::now());
        known.asked_for = updated;
        let config = shared.settings.config();
        let tools = match pr::tools_of(&self.db, &config, &self.tools, &worktree.project) {
            Ok((_, tools)) => tools,
            Err(message) => {
                let why = ReviewFailure::Other { message };
                known.failed = Some(Failed::after(known.failed.take(), why));
                return;
            }
        };
        known.reading = true;
        let (gh, tx) = (self.gh.clone(), shared.reviews().0.clone());
        thread::spawn(move || {
            let repo = github::Repo::on(&of.pull.host, &of.pull.owner, &of.pull.name);
            let read = threads::threads(&tools, &gh, &repo, of.pull.number, pr::GH_TIMEOUT);
            let answer =
                read.map_err(|e| failure(&e.with_reset(&tools, &gh, &repo.host, pr::GH_TIMEOUT)));
            let _ = tx.send(Msg::Answer { of, answer });
        });
    }

    fn answered(&mut self, of: Seen, answer: Result<threads::Review, ReviewFailure>) {
        let Some(known) = self.reviews.get_mut(&of) else {
            return;
        };
        known.reading = false;
        let shown = |pulls: &HashMap<WorktreeRef, Found>, subs: &[Sub]| {
            let mut shown = subs.iter().map(|s| &s.worktree);
            let of = |w: &&WorktreeRef| pulls.get(w).and_then(Found::seen).as_ref() == Some(&of);
            shown.find(of).cloned()
        };
        match answer {
            Ok(read) => {
                let now = crate::now_ms();
                known.asked_for = known.asked_for.max(read.updated_ms);
                // Merged or closed, which the poller finds out later.
                let over = !read.open;
                known.read = Some((read, now));
                // The poller waits long for a `gh` that is gone or signed
                // out, and hides the pull requests meanwhile.
                let mended = known.failed.take().is_some_and(|failed| {
                    matches!(
                        failed.why,
                        ReviewFailure::NoGh {} | ReviewFailure::SignedOut { .. }
                    )
                });
                if (mended || over)
                    && let Some(worktree) = shown(&self.pulls, &self.subs)
                    && let Some(shared) = self.shared.upgrade()
                {
                    shared.look_for_pull(worktree);
                }
            }
            Err(why) => known.failed = Some(Failed::after(known.failed.take(), why)),
        }
        if std::mem::take(&mut known.again)
            && let Some(worktree) = shown(&self.pulls, &self.subs)
        {
            self.look_at(&worktree, Why::Due);
        }
    }

    /// When something that failed is tried again for `worktree`; `None` if
    /// nothing did, or it is being tried.
    fn retried_at(&self, worktree: &WorktreeRef) -> Option<Instant> {
        let found = self.pulls.get(worktree)?;
        let failed = match found.seen() {
            Some(of) => (self.reviews.get(&of).filter(|k| !k.reading)?.failed).as_ref(),
            None => found.failed.as_ref().filter(|_| !found.looking),
        };
        Some(failed?.again)
    }

    fn next_retry(&self) -> Option<Instant> {
        (self.subs.iter())
            .filter_map(|s| self.retried_at(&s.worktree))
            .min()
    }

    /// Tries again what failed and is due, of what is looked at.
    fn retry(&mut self) {
        let now = Instant::now();
        let due: Vec<_> = (self.subs.iter())
            .map(|s| &s.worktree)
            .filter(|w| self.retried_at(w).is_some_and(|at| at <= now))
            .cloned()
            .collect();
        for worktree in due {
            self.look_at(&worktree, Why::Due);
        }
    }

    fn reload_marks(&mut self, which: impl Fn(&Known) -> bool) {
        for (of, known) in &mut self.reviews {
            if which(known)
                && let Some(marks) = logged(marks::of(&self.db, &of.pull))
            {
                known.marks = marks;
            }
        }
    }

    /// Tells each subscriber what changed for it.
    fn publish(&mut self) {
        let (pulls, reviews, fetched) = (&self.pulls, &self.reviews, &self.fetched);
        self.subs.retain_mut(|sub| {
            let Some(found) = pulls.get(&sub.worktree) else {
                return !sub.conn.is_closed();
            };
            let review = match found.seen() {
                Some(of) => PullReview {
                    fetched: (fetched.get(&sub.worktree.project).copied()).unwrap_or_default(),
                    ..review(&of.pull, reviews.get(&of))
                },
                None => PullReview {
                    reading: found.looking,
                    failure: found.failed.as_ref().map(|f| f.why.clone()),
                    ..PullReview::default()
                },
            };
            if sub.told.as_ref() == Some(&review) {
                return true;
            }
            let snapshot = TopicSnapshot::PullReview {
                review: Box::new(review.clone()),
            };
            match sub.told.replace(review) {
                None => sub.conn.subscribe(sub.id, snapshot),
                Some(_) => sub.conn.push_snapshot(sub.id, snapshot),
            }
        });
    }
}

/// The value, or a line in the log.
fn logged<T>(read: rusqlite::Result<T>) -> Option<T> {
    read.inspect_err(|e| eprintln!("chasmd: a review's record: {e}"))
        .ok()
}

/// What `known` of `pull` looks like to a client.
fn review(pull: &PullRef, known: Option<&Known>) -> PullReview {
    let pull = Some(pull.clone());
    let Some(known) = known else {
        return PullReview {
            pull,
            ..PullReview::default()
        };
    };
    let read = match &known.read {
        // Merged or closed, which the poller will tell of too.
        Some((read, _)) if !read.open => return PullReview::default(),
        read => read.as_ref(),
    };
    PullReview {
        pull,
        at: read.map(|(read, at)| ReviewedAt {
            head: read.head.clone(),
            base: read.base.clone(),
            read_ms: *at,
        }),
        reading: known.reading,
        failure: known.failed.as_ref().map(|f| f.why.clone()),
        threads: (read.iter().flat_map(|(read, _)| &read.threads))
            .map(|t| thread(t, &known.marks))
            .collect(),
        fetched: 0,
    }
}

fn thread(t: &threads::Thread, marks: &[marks::Mark]) -> ReviewThread {
    let comments: Vec<ReviewComment> = (t.comments.iter().cloned())
        .map(|c| ReviewComment {
            id: c.id,
            author: c.author,
            bot: c.bot,
            mine: c.mine,
            created_ms: c.created_ms,
            url: c.url,
            body: c.body,
        })
        .collect();
    let marks::Verdict {
        state,
        checked,
        new,
        since_sent,
    } = marks::judge(marks, &t.id, &comments);
    ReviewThread {
        id: t.id.clone(),
        path: t.path.clone(),
        on: match &t.lines {
            None => ThreadOn::File {},
            Some(lines) => ThreadOn::Lines(ThreadLines {
                side: match lines.old {
                    true => ReviewSide::Old,
                    false => ReviewSide::New,
                },
                start: lines.start,
                line: lines.line,
                commit: lines.commit.clone(),
                hunk: lines.hunk.clone(),
            }),
        },
        comments,
        state,
        checked,
        new,
        since_sent,
    }
}

fn failure(e: &GhError) -> ReviewFailure {
    match e {
        GhError::Missing => ReviewFailure::NoGh {},
        GhError::Unauthenticated(host) => ReviewFailure::SignedOut { host: host.clone() },
        GhError::NoAccess(_) => ReviewFailure::NoAccess {},
        GhError::OrgSignIn(_, url) => ReviewFailure::OrgSignIn { url: url.clone() },
        GhError::RateLimited(_, until_ms) => ReviewFailure::RateLimited {
            until_ms: *until_ms,
        },
        GhError::Offline(_) => ReviewFailure::Offline {},
        GhError::TimedOut => ReviewFailure::TooSlow {},
        GhError::Failed(message) => ReviewFailure::Other {
            message: in_its_words(message),
        },
    }
}

/// What GitHub or `gh` said in `message`, without how `gh` exited.
fn in_its_words(message: &str) -> String {
    /// Longer than any sentence of theirs, unlike a page of HTML.
    const MOST: usize = 300;
    let said = (message
        .strip_prefix("gh failed (")
        .and_then(|m| m.split_once("): ")))
    .map_or(message, |(_, said)| said);
    let lines = said.lines().map(|line| line.trim());
    let lines = lines.map(|line| line.strip_prefix("gh: ").unwrap_or(line));
    let said = lines
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    match said.char_indices().nth(MOST) {
        Some((at, _)) => format!("{}…", &said[..at]),
        None if said.is_empty() => message.to_owned(),
        None => said,
    }
}

/// Where `threads` of `pull` are in the worktree `at` of `project`, whose
/// branch's changes start from commit `from`, in their order. Commits it
/// takes that the repository lacks are fetched after this.
pub(crate) fn place(
    shared: &Shared,
    tools: &Tools,
    at: (&ProjectId, &std::path::Path),
    pull: &PullRef,
    versions: Versions<'_>,
    threads: &[ThreadSpot],
    deadline: Instant,
) -> Result<Vec<PlacedThread>, String> {
    let old = |t: &ThreadSpot| matches!(&t.on, ThreadOn::Lines(l) if l.side == ReviewSide::Old);
    let spots: Vec<Spot> = (threads.iter())
        .map(|t| Spot {
            path: t.path.clone(),
            lines: match &t.on {
                ThreadOn::File {} => None,
                ThreadOn::Lines(lines) => Some(threads::Lines {
                    old: lines.side == ReviewSide::Old,
                    start: lines.start,
                    line: lines.line,
                    commit: lines.commit.clone(),
                    hunk: lines.hunk.clone(),
                }),
            },
        })
        .collect();
    let (_, dir) = at;
    let places = placing::place(tools, dir, versions, &spots, deadline)?;
    let missing =
        |p: &placing::Placed| matches!(p.lines, Err(Lost::HeadMissing | Lost::BaseMissing));
    let of = |t: &ThreadSpot| match &t.on {
        ThreadOn::Lines(ThreadLines {
            commit: Some(commit),
            ..
        }) => commit.clone(),
        _ => versions.head.to_owned(),
    };
    let mut lacks = BTreeSet::new();
    for (t, _) in threads.iter().zip(&places).filter(|(_, p)| missing(p)) {
        lacks.insert(of(t));
        // Only what a removed line is on takes the other branch.
        if old(t) {
            lacks.insert(versions.base.to_owned());
        }
    }
    let lacks = (lacks.into_iter())
        .filter(|commit| !placing::has(tools, dir, commit, deadline))
        .collect();
    let reviews = shared.reviews();
    let running = reviews.1.want(shared, at, pull, lacks, &reviews.0);
    let fetching = |commit: &str| running.iter().any(|c| c == commit);
    Ok((threads.iter().zip(places))
        .map(|(t, place)| PlacedThread {
            thread: t.thread.clone(),
            path: place.path,
            at: match (place.lines, &t.on) {
                (Ok(Some(found)), ThreadOn::Lines(lines)) => Place::Lines {
                    side: lines.side,
                    blob: found.blob,
                    first: found.first,
                    last: found.last,
                },
                (Ok(_), _) => Place::File {},
                (Err(lost), _) => Place::Nowhere {
                    why: match lost {
                        Lost::Changed => Unplaced::Changed {},
                        Lost::FileGone => Unplaced::FileGone {},
                        Lost::HeadMissing if fetching(&of(t)) => Unplaced::Fetching {},
                        Lost::BaseMissing if fetching(versions.base) => Unplaced::Fetching {},
                        Lost::HeadMissing => Unplaced::HeadMissing {},
                        Lost::BaseMissing => Unplaced::BaseMissing {},
                    },
                },
            },
        })
        .collect())
}
