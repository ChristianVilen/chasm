//! The open review threads of the pull request of the branch shown: what
//! chasmd tells of them, where each is in the diff, and what the user
//! chooses to do with them.
//!
//! They show over the whole branch's changes only, whose lines they are
//! about, and GitHub is read only while those show. chasmd tells where a
//! thread's lines are in the content of a file ([`FetchReq::PlaceThreads`]);
//! a card goes on lines of the diff only if it is drawn of that content.

use std::rc::Rc;

use chasm_client::View;
use chasm_protocol::{
    Action, Place, PlacedThread, PullRef, PullReview, ReviewSide, ReviewThread, ThreadOn,
    ThreadSeen, ThreadSpot, ThreadState, Topic, Unplaced,
};
use gpui::Subscription;
use markup::review::Comment as Text;

use super::cited::{Cite, Cited, Written};
use super::*;
use crate::sync::Lease;

/// A thread as the panel shows it.
pub(super) struct Thread {
    /// Tells it from the others for as long as the worktree shows.
    pub key: u64,
    /// As chasmd told it, with what was chosen since.
    pub told: ReviewThread,
    /// The text of each of its comments.
    pub texts: Vec<Rc<Text>>,
    /// Its first comment in a line.
    pub summary: SharedString,
}

/// A choice chasmd hasn't taken yet.
struct Choice {
    id: ActionId,
    threads: Vec<String>,
    checked: bool,
}

/// Where a thread's card goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum At {
    /// Under these rows of its file's diff.
    Lines(Placed, Side),
    /// Over its file's diff: it is on the whole file, or this is why it has
    /// no line.
    Top(Option<Why>),
    /// Its file isn't in the changes.
    Away,
    /// It is being found.
    Unknown,
}

/// Why a thread has no line in the diff.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Why {
    Changed,
    FileGone,
    HeadMissing,
    BaseMissing,
    /// What tells it is being fetched.
    Fetching,
    /// It couldn't be looked for.
    Unread,
    /// The diff doesn't have it.
    NotShown,
}

/// Where the threads are, as asked.
#[derive(Clone, PartialEq)]
struct Question {
    what: FetchReq,
    /// The [`ChangesView::generation`] then.
    generation: u64,
    /// The commits fetched by then, as [`PullReview::fetched`] counts them.
    fetched: u32,
}

/// Lines of the content `blob` of one side of a file.
#[derive(Clone, PartialEq)]
struct Lines {
    side: ReviewSide,
    blob: String,
    first: u32,
    last: u32,
}

/// How long a patch read again waits for where the threads are.
const WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// Patches read again that wait to show until it is known where the threads
/// on their lines are, so that lines and cards move at once.
#[derive(Default)]
struct Waiting {
    patches: Vec<(Asked, Result<FetchBody, chasm_protocol::FetchError>)>,
    /// Shows them if that takes too long.
    timer: Option<Task<()>>,
}

#[derive(Default)]
pub(super) struct Threads {
    /// The worktree whose pull request it is.
    worktree: Option<WorktreeRef>,
    /// Held while its threads show.
    pub lease: Option<(Lease, Subscription)>,
    /// As told last.
    review: Option<PullReview>,
    /// The user asked for them to be read again, which hasn't ended yet.
    asked: bool,
    list: Vec<Thread>,
    keys: HashMap<String, u64>,
    choices: Vec<Choice>,
    /// How far chasmd was told that they were looked at, by GitHub's ids of
    /// the thread and its last comment, since they show.
    looked: HashMap<String, String>,
    /// Those whose cards were opened though they are done with, by key.
    pub open: HashSet<u64>,
    places: HashMap<String, PlacedThread>,
    /// What `places` answers.
    placed: Option<Question>,
    asking: Option<(FetchId, Question)>,
    /// They couldn't be looked for.
    failed: bool,
    /// The lines each was last on, by key: it stays there while the diff
    /// is still of that content and it is being looked for again.
    held: HashMap<u64, Lines>,
    waiting: Waiting,
    /// The first of them is to be brought into view once it is known where
    /// they are.
    pub to_first: bool,
}

impl Threads {
    /// What is kept of them while another worktree shows.
    fn put_away(mut self) -> Self {
        // A choice under way is taken for made; chasmd's word replaces it.
        let shown = std::mem::take(&mut self.list);
        if let Some(review) = &mut self.review {
            review.threads = shown.iter().map(|t| t.told.clone()).collect();
        }
        self.list = shown;
        Self {
            lease: None,
            asked: false,
            choices: Vec::new(),
            looked: HashMap::new(),
            asking: None,
            waiting: Waiting::default(),
            to_first: false,
            ..self
        }
    }

    pub fn none_checked(&self) -> bool {
        self.checked_but(&[])
    }

    /// No others than `keys` are checked, also while they don't show.
    pub fn checked_but(&self, keys: &[u64]) -> bool {
        (self.list.iter()).all(|t| !t.told.checked || keys.contains(&t.key))
    }

    #[cfg(test)]
    pub fn is_asking(&self) -> bool {
        self.asking.is_some()
    }

    fn rebuild(&mut self) {
        let was: HashMap<String, Rc<Text>> = (self.list.drain(..))
            .flat_map(|t| t.told.comments.into_iter().zip(t.texts))
            .map(|(comment, text)| (comment.body, text))
            .collect();
        let review = self.review.as_ref();
        for told in review.map_or(&[][..], |r| &r.threads) {
            let mut told = told.clone();
            for choice in &self.choices {
                if !choice.threads.contains(&told.id) {
                    continue;
                }
                told.checked = choice.checked;
            }
            let next = self.keys.len() as u64 + 1;
            let key = *self.keys.entry(told.id.clone()).or_insert(next);
            let texts: Vec<_> = (told.comments.iter())
                .map(|c| match was.get(&c.body) {
                    Some(text) => text.clone(),
                    None => Rc::new(Text::parse(&c.body)),
                })
                .collect();
            let summary = texts.first().and_then(|t| t.summary()).unwrap_or_default();
            self.list.push(Thread {
                key,
                told,
                texts,
                summary: summary.into(),
            });
        }
    }
}

/// The session a thread in `state` was sent to.
pub(super) fn went_to(state: &ThreadState) -> Option<SessionId> {
    match state {
        ThreadState::Queued { session, .. }
        | ThreadState::Sent { session, .. }
        | ThreadState::Failed { session, .. }
        | ThreadState::Drafted { session } => Some(*session),
        ThreadState::Open {} => None,
    }
}

/// `thread` is in a queued prompt, or went to an agent in one.
pub(super) fn was_sent(thread: &ReviewThread) -> bool {
    matches!(
        thread.state,
        ThreadState::Queued { .. } | ThreadState::Sent { .. }
    )
}

impl Lines {
    /// A patch of `ids` has their content.
    fn shown_in(&self, ids: &PatchIds) -> bool {
        let shown = match self.side {
            ReviewSide::Old => &ids.old,
            ReviewSide::New => &ids.new,
        };
        shown.as_ref() == Some(&self.blob)
    }

    /// Where the rows `prepared` of that patch have them.
    fn rows(&self, prepared: &Prepared) -> Option<At> {
        let side = match self.side {
            ReviewSide::Old => Side::Old,
            ReviewSide::New => Side::New,
        };
        let row = |number| prepared.row_of(side == Side::New, number);
        let (a, b) = row(self.first).zip(row(self.last))?;
        let stale = false;
        Some(At::Lines(Placed { a, b, stale }, side))
    }
}

impl Thread {
    fn seen(&self) -> Option<ThreadSeen> {
        Some(ThreadSeen {
            thread: self.told.id.clone(),
            comment: self.told.comments.last()?.id.clone(),
            sent: match self.told.state {
                ThreadState::Queued { prompt, .. }
                | ThreadState::Sent { prompt, .. }
                | ThreadState::Failed { prompt, .. } => Some(prompt),
                _ => None,
            },
        })
    }
}

impl ChangesView {
    /// The review of the pull request of the branch shown, if it is known.
    pub(super) fn review(&self) -> Option<&PullReview> {
        self.told_review().filter(|r| r.pull.is_some())
    }

    /// What chasmd told of the review of the branch shown, which may be why
    /// its pull request couldn't be looked for.
    pub(super) fn told_review(&self) -> Option<&PullReview> {
        (self.threads.review.as_ref()).filter(|_| self.shows_threads())
    }

    /// The changes shown are those the threads are about.
    fn shows_threads(&self) -> bool {
        self.scope == (ChangeScope::Branch {})
            && self.worktree.is_some()
            && self.threads.worktree == self.worktree
    }

    pub(super) fn threads(&self) -> &[Thread] {
        self.review().map_or(&[], |_| &self.threads.list)
    }

    /// Whether the user chooses which of their comments go: there are threads
    /// beside them, in this scope or on the branch's changes.
    pub(super) fn chooses(&self) -> bool {
        self.threads.worktree == self.worktree && !self.threads.list.is_empty()
    }

    pub(super) fn thread(&self, key: u64) -> Option<&Thread> {
        self.threads().iter().find(|t| t.key == key)
    }

    /// Those that go with what is sent next.
    pub(super) fn checked_threads(&self) -> impl Iterator<Item = &Thread> {
        self.threads().iter().filter(|t| t.told.checked)
    }

    /// How many of those are on the file at `path`.
    pub(super) fn checked_on(&self, path: &str) -> usize {
        let Some(file) = self.files().iter().find(|f| f.path == path) else {
            return 0;
        };
        self.checked_threads()
            .filter(|t| self.on_file(t, file))
            .count()
    }

    pub(super) fn thread_unfolded(&self, thread: &Thread) -> bool {
        thread.told.checked || self.threads.open.contains(&thread.key)
    }

    /// Reads the threads while the branch's changes show, and lets go of
    /// them when they don't.
    pub(super) fn follow_review(&mut self, cx: &mut Context<Self>) {
        let shows = self.watching && self.scope == (ChangeScope::Branch {});
        self.swap_threads(cx);
        if !shows {
            self.leave_threads(cx);
        }
        let Some(worktree) = self.worktree.clone().filter(|_| shows) else {
            self.threads.lease = None;
            self.threads.asked = false;
            self.queues.clear();
            return;
        };
        if self.threads.lease.is_some() {
            return;
        }
        let topic = Topic::PullReview { worktree };
        let lease = self.hub.update(cx, |hub, cx| hub.acquire(topic, cx));
        let told = cx.observe(lease.cell(), |this, _, cx| this.review_told(cx));
        self.threads.lease = Some((lease, told));
        self.follow_queues(cx);
        self.review_told(cx);
    }

    /// Has the threads be those of the worktree shown, as they were when it was
    /// left, until chasmd tells of them again.
    pub(super) fn swap_threads(&mut self, cx: &mut Context<Self>) {
        if self.threads.worktree == self.worktree {
            return;
        }
        self.leave_threads(cx);
        let at = (self.kept_threads.iter()).position(|k| k.worktree == self.worktree);
        let threads = match at {
            Some(at) => self.kept_threads.remove(at),
            None => Threads {
                worktree: self.worktree.clone(),
                ..Threads::default()
            },
        };
        let left = std::mem::replace(&mut self.threads, threads);
        if left.worktree.is_some() && left.review.is_some() {
            self.kept_threads.push(left.put_away());
            if self.kept_threads.len() > KEPT {
                self.kept_threads.remove(0);
            }
        }
        // The keys of its threads are used again.
        self.marked = None;
    }

    /// The threads show no more: what was new in them has been seen.
    fn leave_threads(&mut self, cx: &mut Context<Self>) {
        self.look_at_threads(true, cx);
        self.threads.looked.clear();
    }

    fn review_told(&mut self, cx: &mut Context<Self>) {
        let Some((lease, _)) = &self.threads.lease else {
            return;
        };
        // What was told before a connection dropped stays meanwhile.
        let review = match self.hub.read(cx).view(lease) {
            Some((View::PullReview(review), true)) => (**review).clone(),
            // Its status says that they may be old.
            _ => return cx.notify(),
        };
        self.take_review(review, cx);
    }

    /// Tells chasmd which threads the user looked at, which has what comes
    /// after them be new: at once those with nothing new in them, and once
    /// they show no more (`left`), all the others. Until then those are new,
    /// but for what is chosen of them: that isn't looking, and what is taken
    /// back is as new as before.
    fn look_at_threads(&mut self, left: bool, cx: &mut Context<Self>) {
        let review = self.threads.review.as_ref();
        let read = review.filter(|r| r.at.is_some() && self.threads.lease.is_some());
        let Some(pull) = read.and_then(|r| r.pull.clone()) else {
            return;
        };
        let looked = &self.threads.looked;
        // That it has none is told once too.
        let none = self.threads.list.is_empty() && !looked.contains_key("");
        // What chasmd told last may be of the choice before.
        let choosing = |t: &Thread| {
            let mut choices = self.threads.choices.iter();
            choices.any(|choice| choice.threads.contains(&t.told.id))
        };
        let seen = |t: &Thread| match (&t.told.state, t.told.new) {
            _ if choosing(t) => None,
            (ThreadState::Open {} | ThreadState::Failed { .. }, 0) => t.seen(),
            (state, 0) if went_to(state).is_some() => None,
            _ => t.seen().filter(|_| left),
        };
        let seen: Vec<_> = (self.threads.list.iter())
            .filter_map(seen)
            .filter(|seen| looked.get(&seen.thread) != Some(&seen.comment))
            .collect();
        if seen.is_empty() && !none {
            return;
        }
        if none {
            (self.threads.looked).insert(String::new(), String::new());
        }
        let told = (seen.iter()).map(|seen| (seen.thread.clone(), seen.comment.clone()));
        self.threads.looked.extend(told);
        // As chasmd will tell.
        let all = |t: &ReviewThread| {
            let last = t.comments.last().map(|c| &c.id);
            (seen.iter()).any(|seen| seen.thread == t.id && Some(&seen.comment) == last)
        };
        let review = self.threads.review.iter_mut().flat_map(|r| &mut r.threads);
        let list = self.threads.list.iter_mut().map(|t| &mut t.told);
        for thread in review.chain(list).filter(|t| all(t)) {
            thread.new = 0;
        }
        let action = Action::LookedAtThreads {
            pull,
            threads: seen,
        };
        self.hub.update(cx, |hub, _| hub.act(action));
    }

    pub(super) fn take_review(&mut self, review: PullReview, cx: &mut Context<Self>) {
        if self.threads.review.as_ref() != Some(&review) {
            self.show_told(review, cx);
        }
        self.place_threads(cx);
        self.go_to_first(cx);
    }

    fn show_told(&mut self, review: PullReview, cx: &mut Context<Self>) {
        let pull = |r: &Option<PullReview>| r.as_ref().and_then(|r| r.pull.clone());
        if pull(&self.threads.review) != review.pull {
            self.threads.places.clear();
            self.threads.placed = None;
            self.threads.held.clear();
            self.said.whole.clear();
        }
        let was = self.threads.review.replace(review);
        let ended = |now: &PullReview| {
            !now.reading
                && was
                    .is_none_or(|was| was.reading || was.at != now.at || was.failure != now.failure)
        };
        if self.threads.review.as_ref().is_some_and(ended) {
            self.threads.asked = false;
        }
        let reading = self.reading_on();
        self.threads_changed(cx);
        self.resume(reading, None);
        self.look_at_threads(false, cx);
    }

    /// What is read of the diff, once it is scrolled or a comment is being
    /// written: from its top, cards that come over a file show.
    fn reading_on(&self) -> Option<reading::Reading> {
        let top = self.list.logical_scroll_top();
        let scrolled = top.item_ix > 0 || top.offset_in_item > px(0.) || self.settling.is_some();
        let scrolled = scrolled || self.drafting.is_some();
        self.reading().filter(|_| scrolled)
    }

    /// Draws the threads as they are now.
    fn threads_changed(&mut self, cx: &mut Context<Self>) {
        self.threads.rebuild();
        if let Some((_, Goal::Thread(key))) = self.going
            && self.thread(key).is_none()
        {
            self.going = None;
        }
        self.follow_queues(cx);
        self.relist_threads();
        self.keep_selected(cx);
        self.close_stale_menu();
        cx.notify();
    }

    /// Puts the threads' cards where they go now, measured again.
    pub(super) fn relist_threads(&mut self) {
        self.relist();
        for at in 0..self.items.len() {
            if matches!(self.items[at], Item::Thread(..)) {
                self.list.remeasure_items(at..at + 1);
            }
        }
    }

    /// What to ask to learn where the threads are in the files as they are
    /// now, if there are any.
    fn question(&self) -> Option<Question> {
        let review = self.review()?;
        let (at, pull) = (review.at.clone()?, review.pull.clone()?);
        let worktree = self.worktree.clone()?;
        let spots: Vec<_> = (review.threads.iter())
            .map(|t| ThreadSpot {
                thread: t.id.clone(),
                path: t.path.clone(),
                on: t.on.clone(),
            })
            .collect();
        (!spots.is_empty()).then(|| Question {
            what: FetchReq::PlaceThreads {
                worktree,
                pull,
                head: at.head,
                base: at.base,
                threads: spots,
            },
            generation: self.generation,
            fetched: review.fetched,
        })
    }

    /// Asks where the threads are in the files as they are now, unless that
    /// is known or being asked.
    pub(super) fn place_threads(&mut self, cx: &mut Context<Self>) {
        if self.threads.asking.is_some() {
            return;
        }
        let Some(question) = self.question() else {
            return;
        };
        if self.threads.placed.as_ref() == Some(&question) {
            return;
        }
        let me = cx.weak_entity();
        let id = self.hub.update(cx, |hub, _| {
            hub.fetch_to(question.what.clone(), me, Self::fetched)
        });
        self.threads.asking = Some((id, question));
    }

    /// Takes the answer `fetched` if it is where the threads are.
    pub(super) fn threads_placed(&mut self, fetched: &Fetched, cx: &mut Context<Self>) -> bool {
        let asked = (self.threads.asking).take_if(|(id, _)| *id == fetched.req);
        let Some((_, question)) = asked else {
            return false;
        };
        self.hold_threads();
        match &fetched.body {
            Ok(FetchBody::ThreadsPlaced { threads }) => {
                self.threads.places = (threads.iter())
                    .map(|p| (p.thread.clone(), p.clone()))
                    .collect();
                self.threads.placed = Some(question);
                self.threads.failed = false;
                // The files or the threads changed meanwhile.
                self.place_threads(cx);
            }
            // A change of either asks again, also one meanwhile.
            _ => {
                self.threads.failed = true;
                if self.question().is_some_and(|now| now != question) {
                    self.place_threads(cx);
                }
            }
        }
        // Rows of the patch may come between, but the box stays.
        let writing = self.reading_on().filter(|_| self.drafting.is_some());
        self.show_waiting(false, cx);
        self.let_go();
        self.show_threads(None, cx);
        let reading = writing.or_else(|| self.reading_on());
        self.relist_threads();
        self.resume(reading, None);
        self.arrive(cx);
        cx.notify();
        true
    }

    /// The files of `renamed`, by their old paths, are listed by their new
    /// ones: the threads on them go along until they are placed again.
    pub(super) fn rename_threads(&mut self, renamed: &HashMap<String, String>) {
        for thread in &self.threads.list {
            let old = matches!(&thread.told.on, ThreadOn::Lines(l) if l.side == ReviewSide::Old);
            if let Some(placed) = self.threads.places.get_mut(&thread.told.id)
                && let Some(new) = renamed.get(&placed.path).filter(|_| !old)
            {
                placed.path = new.clone();
            }
        }
    }

    /// `body`, the patch `asked` for, shows once it is known where the
    /// threads on its file's lines are in it, if the file's diff is up and
    /// they are being looked for. None if it waits.
    pub(super) fn wait_for_places(
        &mut self,
        asked: Asked,
        body: &Result<FetchBody, chasm_protocol::FetchError>,
        cx: &mut Context<Self>,
    ) -> Option<Asked> {
        // One that waits is older.
        (self.threads.waiting.patches).retain(|(was, _)| was.what != asked.what);
        if !self.waits(&asked, body) {
            return Some(asked);
        }
        let waiting = &mut self.threads.waiting;
        waiting.patches.push((asked, body.clone()));
        if waiting.timer.is_none() {
            waiting.timer = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(WAIT).await;
                this.update(cx, |this, cx| {
                    this.show_waiting(true, cx);
                    this.arrive(cx);
                    cx.notify();
                })
                .ok();
            }));
        }
        None
    }

    fn waits(&self, asked: &Asked, body: &Result<FetchBody, chasm_protocol::FetchError>) -> bool {
        let FetchReq::ChangedFile { path, .. } = &asked.what else {
            return false;
        };
        let Some(file) = self.files().iter().find(|f| f.path == *path) else {
            return false;
        };
        let ids = match body {
            Ok(FetchBody::ChangedFile {
                patch: FilePatch::Hunks { ids, .. },
            }) => Some(ids),
            _ => None,
        };
        let known = |t: &Thread| {
            (self.lines_of(t).zip(ids)).is_some_and(|(lines, ids)| lines.shown_in(ids))
        };
        matches!(self.patches.get(path), Some(Patch::Ready { .. }))
            && self.threads.asking.is_some()
            && (self.threads().iter())
                .filter(|t| self.on_file(t, file) && !known(t))
                .any(|t| matches!(self.thread_at(t), At::Lines(..)))
    }

    /// The patch asked for by `what` came and waits.
    pub(super) fn is_waiting(&self, what: &FetchReq) -> bool {
        (self.threads.waiting.patches.iter())
            .any(|(asked, _)| asked.what == *what && asked.generation == self.generation)
    }

    /// Shows the patches that waited and needn't any more, or `all`.
    fn show_waiting(&mut self, all: bool, cx: &mut Context<Self>) {
        for (asked, body) in std::mem::take(&mut self.threads.waiting.patches) {
            match all || !self.waits(&asked, &body) {
                true => self.take_patch(&asked, &body, cx),
                false => self.threads.waiting.patches.push((asked, body)),
            }
        }
        if self.threads.waiting.patches.is_empty() {
            self.threads.waiting.timer = None;
        }
    }

    pub(super) fn drop_waiting(&mut self) {
        self.threads.waiting = Waiting::default();
    }

    /// The lines chasmd found `thread` on.
    fn lines_of(&self, thread: &Thread) -> Option<Lines> {
        match &self.threads.places.get(&thread.told.id)?.at {
            Place::Lines {
                side,
                blob,
                first,
                last,
            } => Some(Lines {
                side: *side,
                blob: blob.clone(),
                first: *first,
                last: *last,
            }),
            _ => None,
        }
    }

    /// Whether `file` of the listing is the one `thread` is on.
    pub(super) fn on_file(&self, thread: &Thread, file: &ChangedFile) -> bool {
        let placed = self.threads.places.get(&thread.told.id);
        let path = placed.map_or(&thread.told.path, |p| &p.path);
        let old = matches!(&thread.told.on, ThreadOn::Lines(l) if l.side == ReviewSide::Old);
        if !old || placed.is_none() {
            return file.path == *path;
        }
        // Lines removed are found by the path their file started with.
        let started = |f: &ChangedFile| match (&f.old_path, f.status) {
            (_, 'A' | 'C') => false,
            (Some(old), _) => old == path,
            (None, _) => f.path == *path,
        };
        started(file) || file.path == *path && !self.files().iter().any(started)
    }

    /// Its file's index in the listing.
    pub(super) fn file_of(&self, thread: &Thread) -> Option<usize> {
        (self.files().iter()).position(|file| self.on_file(thread, file))
    }

    /// Its file is in the changes, but the view leaves it out.
    pub(super) fn thread_hidden(&self, thread: &Thread) -> bool {
        self.hide_tests
            && self.file_of(thread).is_some()
            && review::is_test(self.thread_path(thread))
    }

    /// The path of its file here, or in the pull request until it is known.
    pub(super) fn thread_path<'a>(&'a self, thread: &'a Thread) -> &'a str {
        match self.file_of(thread) {
            Some(index) => &self.files()[index].path,
            None => (self.threads.places.get(&thread.told.id))
                .map_or(&thread.told.path, |placed| &placed.path),
        }
    }

    /// Why `thread` has no lines in its file, if chasmd found none.
    fn nowhere(&self, thread: &Thread) -> Option<Why> {
        let Place::Nowhere { why } = &self.threads.places.get(&thread.told.id)?.at else {
            return None;
        };
        Some(match why {
            Unplaced::Changed {} => Why::Changed,
            Unplaced::FileGone {} => Why::FileGone,
            Unplaced::HeadMissing {} => Why::HeadMissing,
            Unplaced::BaseMissing {} => Why::BaseMissing,
            // Asked again as that was over, and not answered.
            Unplaced::Fetching {} if self.threads.failed => Why::Unread,
            Unplaced::Fetching {} => Why::Fetching,
        })
    }

    /// The lines `thread` is on changed since.
    pub(super) fn thread_changed(&self, thread: &Thread) -> bool {
        self.nowhere(thread) == Some(Why::Changed)
    }

    /// Where `thread` is in the diff as it is drawn.
    pub(super) fn thread_at(&self, thread: &Thread) -> At {
        let Some(file) = self.file_of(thread).map(|index| &self.files()[index]) else {
            return match self.listing {
                Listing::Ready(_) => At::Away,
                _ => At::Unknown,
            };
        };
        let nowhere = self.nowhere(thread);
        if matches!(thread.told.on, ThreadOn::File {}) {
            // Its commit matters only to lines.
            return At::Top(nowhere.filter(|why| *why == Why::FileGone));
        }
        let placed = self.threads.places.contains_key(&thread.told.id);
        // There is no diff to read.
        let undrawn = file.lines.is_none() || self.ignore_whitespace && file.whitespace_only;
        if placed && undrawn {
            return At::Top(Some(nowhere.unwrap_or(Why::NotShown)));
        }
        let patch = self.patches.get(&file.path);
        let lines = self.lines_of(thread);
        let mut reading = false;
        if let Some(Patch::Ready {
            prepared,
            ids,
            stale,
            ..
        }) = patch
        {
            if let Some(lines) = lines.as_ref().filter(|lines| lines.shown_in(ids)) {
                return match lines.rows(prepared) {
                    Some(at) => at,
                    None if self.showing_lines_of(&file.path) => At::Unknown,
                    None => At::Top(Some(Why::NotShown)),
                };
            }
            // The patch and the places are read apart: until both are of
            // the files as they are, it stays on the lines it was on, if
            // those still show.
            reading = *stale || self.threads.asking.is_some();
            let held = (self.threads.held.get(&thread.key))
                .filter(|held| reading && held.shown_in(ids))
                .and_then(|held| held.rows(prepared));
            if let Some(at) = held {
                return at;
            }
        }
        match (nowhere, lines, patch) {
            (Some(why), ..) => At::Top(Some(why)),
            (None, None, _) if self.threads.failed => At::Top(Some(Why::Unread)),
            (None, None, _) | (_, _, None) => At::Unknown,
            (_, _, Some(Patch::Ready { .. })) if reading => At::Unknown,
            (_, _, Some(Patch::Ready { .. })) if self.threads.failed => At::Top(Some(Why::Unread)),
            _ => At::Top(Some(Why::NotShown)),
        }
    }

    /// Which lines `thread` is on, as its row names them: `16-18`.
    pub(super) fn range_of(&self, thread: &Thread) -> Option<String> {
        let ThreadOn::Lines(lines) = &thread.told.on else {
            return None;
        };
        let here = self.lines_of(thread).map(|l| (l.first, l.last));
        Some(Written::found(lines, here).range(here))
    }

    /// Remembers the lines the threads are on, before they are placed anew.
    fn hold_threads(&mut self) {
        let held: Vec<_> = (self.threads().iter())
            .filter_map(|t| {
                let path = &self.files()[self.file_of(t)?].path;
                let Some(Patch::Ready { ids, .. }) = self.patches.get(path) else {
                    return None;
                };
                let lines = self.lines_of(t).filter(|lines| lines.shown_in(ids))?;
                Some((t.key, lines))
            })
            .collect();
        self.threads.held.extend(held);
    }

    /// Forgets the lines threads were on that are on none in the files as
    /// they are now, once those show.
    fn let_go(&mut self) {
        let gone: Vec<_> = (self.threads().iter())
            .filter(|t| self.lines_of(t).is_none())
            .filter(|t| {
                let path = self.file_of(t).map(|index| &self.files()[index].path);
                path.is_none_or(|path| {
                    !matches!(
                        self.patches.get(path),
                        Some(Patch::Ready { stale: true, .. })
                    )
                })
            })
            .map(|t| t.key)
            .collect();
        for key in gone {
            self.threads.held.remove(&key);
        }
    }

    /// Has the unchanged lines that threads on the file at `path`, or on
    /// any, are on show.
    pub(super) fn show_threads(&mut self, path: Option<&str>, cx: &mut Context<Self>) {
        let hidden: Vec<_> = (self.threads().iter())
            .filter(|t| self.thread_at(t) == At::Top(Some(Why::NotShown)))
            .filter_map(|t| Some((self.thread_path(t).to_owned(), self.lines_of(t)?)))
            .filter(|(on, _)| path.is_none_or(|path| on == path))
            .collect();
        for (path, lines) in hidden {
            let end = |line| match lines.side {
                ReviewSide::Old => (Some(line), None),
                ReviewSide::New => (None, Some(line)),
            };
            if self.show_lines_of(&path, end(lines.first), end(lines.last), cx) {
                self.relist_path(&path);
            }
        }
    }

    /// Has the thread `key` go with what is sent next, or stay out of it.
    pub(super) fn choose_thread(&mut self, key: u64, checked: bool, cx: &mut Context<Self>) {
        self.choose_these(&[key], checked, cx);
    }

    /// Has all of `range` go or stay, as `clicked` in it does. Those sent
    /// before stay as they are, unless clicked.
    pub(super) fn choose_range(
        &mut self,
        range: &[Marked],
        clicked: Marked,
        checked: bool,
        cx: &mut Context<Self>,
    ) {
        let mut keys = Vec::new();
        let mut own = Vec::new();
        for of in range {
            match *of {
                Marked::Thread(key) => {
                    let takes = self.thread(key).is_some_and(|t| {
                        *of == clicked || !was_sent(&t.told) && t.told.checked != checked
                    });
                    keys.extend(takes.then_some(key));
                }
                Marked::Own(id) => own.push(id),
            }
        }
        for id in own {
            self.choose_comment(id, checked, cx);
        }
        self.choose_these(&keys, checked, cx);
    }

    fn choose_these(&mut self, keys: &[u64], checked: bool, cx: &mut Context<Self>) {
        let seen: Vec<_> = (keys.iter())
            .filter_map(|key| self.thread(*key).and_then(Thread::seen))
            .collect();
        if seen.is_empty() {
            return;
        }
        self.go_on();
        self.keep_writing();
        self.threads.open.retain(|key| !keys.contains(key));
        self.have_go(seen, checked, cx);
        self.threads_changed(cx);
    }

    /// What a click on the box for all threads does: takes in all that weren't
    /// sent, which are chosen again one by one, or leaves all out if some go.
    /// `None` if there is nothing to take in.
    pub(super) fn next_threads(&self) -> Option<bool> {
        let takes_in = self.checked_threads().next().is_none();
        let open = self.threads().iter().any(|t| !was_sent(&t.told));
        (!takes_in || open).then_some(takes_in)
    }

    /// Chooses among all threads, as [`Self::next_threads`] says.
    pub(super) fn choose_threads(&mut self, cx: &mut Context<Self>) {
        let Some(checked) = self.next_threads() else {
            return;
        };
        let keys: Vec<_> = (self.threads().iter())
            .filter(|t| t.told.checked != checked && !(checked && was_sent(&t.told)))
            .map(|t| t.key)
            .collect();
        self.threads.open.clear();
        self.choose_these(&keys, checked, cx);
    }

    fn have_go(&mut self, threads: Vec<ThreadSeen>, checked: bool, cx: &mut Context<Self>) {
        let Some(pull) = self.review().and_then(|r| r.pull.clone()) else {
            return;
        };
        if threads.is_empty() {
            return;
        }
        let ids = threads.iter().map(|t| t.thread.clone()).collect();
        let action = Action::LeaveOutThreads {
            pull,
            threads,
            left_out: !checked,
        };
        let id = self.hub.update(cx, |hub, _| hub.act(action));
        self.threads.choices.push(Choice {
            id,
            threads: ids,
            checked,
        });
    }

    /// chasmd took or refused a choice: what it tells of the threads holds
    /// again. True if `acked` is of one.
    pub(super) fn choice_acked(&mut self, acked: &Acked, cx: &mut Context<Self>) -> bool {
        let choices = &mut self.threads.choices;
        let Some(at) = choices.iter().position(|c| c.id == acked.id) else {
            return false;
        };
        choices.remove(at);
        if let ActResult::Rejected { reason } = &acked.result {
            let why = crate::review_failure::refusal(reason);
            let worktree = self.worktree.clone();
            let why = Outcome::Refused(format!("Not changed: {why}"));
            self.outcome = worktree.map(|worktree| (worktree, why));
        }
        self.threads_changed(cx);
        true
    }

    /// Unfolds the card of a thread that is done with, or folds it again.
    pub(super) fn toggle_thread(&mut self, key: u64, cx: &mut Context<Self>) {
        self.keep_writing();
        if !self.threads.open.remove(&key) {
            self.threads.open.insert(key);
            self.opened = Some((key, None));
        }
        self.cards_changed(cx);
    }

    /// Draws the cards as they are open now.
    pub(super) fn cards_changed(&mut self, cx: &mut Context<Self>) {
        self.relist_threads();
        self.keep_selected(cx);
        cx.notify();
    }

    /// Brings the thread `key` into view with its card unfolded; one whose
    /// file isn't in the changes unfolds in the list.
    pub(super) fn go_to_thread(&mut self, key: u64, cx: &mut Context<Self>) {
        let Some(thread) = self.thread(key) else {
            return;
        };
        if self.thread_at(thread) == At::Away {
            self.toggle_thread(key, cx);
            if self.threads.open.contains(&key) {
                self.keys_scroll_list = true;
                self.show_listed(Marked::Thread(key));
            }
            return;
        }
        let path = self.thread_path(thread).to_owned();
        if !thread.told.checked {
            self.threads.open.insert(key);
        }
        self.relist_threads();
        self.go_to(path, Goal::Thread(key), cx);
    }

    /// Shows the branch's changes at the first thread of its pull request,
    /// once they are read.
    pub fn show_review(&mut self, cx: &mut Context<Self>) {
        self.show_scope(ChangeScope::Branch {}, cx);
        self.threads.to_first = true;
        self.go_to_first(cx);
    }

    /// The first thread in [order](Self::threads_in_order), those done with
    /// after the others, but those of no file in the changes last.
    pub(super) fn first_thread(&self) -> Option<u64> {
        let rank = |t: &&&Thread| (self.file_of(t).is_none(), !t.told.checked);
        let order = self.threads_in_order();
        order.iter().min_by_key(rank).map(|t| t.key)
    }

    /// Goes where [`Self::show_review`] was asked to, if that is known by
    /// now: to the [first thread](Self::first_thread), in the open list if its
    /// file isn't in the changes.
    pub(super) fn go_to_first(&mut self, cx: &mut Context<Self>) {
        let listed = self.next.is_none() && matches!(self.listing, Listing::Ready(_));
        let told = self.told_review();
        let Some(review) = told.filter(|_| self.threads.to_first && listed) else {
            return;
        };
        if self.threads().is_empty() {
            // After a failure they may come much later, when the user is
            // long busy elsewhere in the diff.
            self.threads.to_first =
                review.reading || (review.at.is_none() && review.failure.is_none());
            return;
        }
        if self.threads.asking.is_some() {
            return;
        }
        let Some(key) = self.first_thread() else {
            return;
        };
        let away = (self.thread(key)).is_some_and(|t| self.thread_at(t) == At::Away);
        self.threads.to_first = false;
        if away {
            return self.show_away(key, cx);
        }
        let found = (self.thread(key)).is_some_and(|t| self.thread_at(t) != At::Unknown);
        self.go_to_thread(key, cx);
        // Its file's rows, which are read once it shows, tell which of its
        // threads is the first.
        self.threads.to_first = !found;
    }

    /// Shows the card of the thread `key`, whose file isn't in the changes,
    /// in the list.
    pub(super) fn show_away(&mut self, key: u64, cx: &mut Context<Self>) {
        self.tray_open = true;
        self.keys_scroll_list = true;
        self.threads.open.insert(key);
        self.show_listed(Marked::Thread(key));
        cx.notify();
    }

    /// The line `thread` ends on, which counts until its row is known.
    pub(super) fn last_line(&self, thread: &Thread) -> usize {
        self.lines_of(thread).map_or(0, |lines| lines.last as usize)
    }

    /// A thread of a file that isn't in the changes shows its card in the
    /// list once clicked there.
    pub(super) fn listed_open(&self, thread: &Thread) -> bool {
        self.threads.open.contains(&thread.key) && self.thread_at(thread) == At::Away
    }

    /// The user waits for the threads to be read again.
    pub(super) fn reading_again(&self, cx: &gpui::App) -> bool {
        self.threads.asked
            && self.review().is_some_and(|r| r.reading)
            && crate::review_failure::cut_off(self.hub.read(cx), cx).is_none()
    }

    /// Has GitHub asked for the threads again, if they show.
    pub(super) fn read_review(&mut self, cx: &mut Context<Self>) {
        let shows = self.threads.lease.is_some();
        if let Some(worktree) = self.worktree.clone().filter(|_| shows) {
            self.threads.asked = true;
            self.hub
                .update(cx, |hub, _| hub.act(Action::ReadReview { worktree }));
            cx.notify();
        }
    }

    /// `own` comments and the threads with these `keys` as one prompt, and
    /// which threads those are; none without a thread.
    pub(super) fn with_threads(
        &self,
        own: &[Comment],
        keys: &[u64],
        cx: &gpui::App,
    ) -> Option<(String, (PullRef, Vec<ThreadSeen>))> {
        let pull = self.review()?.pull.clone()?;
        let going: Vec<_> = (self.threads_in_order().into_iter())
            .filter(|t| keys.contains(&t.key))
            .collect();
        let seen: Vec<_> = going.iter().filter_map(|t| t.seen()).collect();
        // Those of files that changed since would be told as of now.
        let now = self.generation;
        let sure = self.threads.asking.is_none()
            && !self.threads.failed
            && (self.threads.placed.as_ref()).is_some_and(|q| q.generation == now);
        let place = |t: &Thread| self.threads.places.get(&t.told.id).filter(|_| sure);
        let cited: Vec<_> = (going.iter())
            .map(|t| Cited {
                thread: &t.told,
                path: match sure {
                    true => self.thread_path(t),
                    false => &t.told.path,
                },
                texts: &t.texts,
                at: match place(t).map(|p| &p.at) {
                    Some(Place::Lines { first, last, .. }) => Cite::Here(*first, *last),
                    Some(Place::Nowhere { why }) => match why {
                        Unplaced::Changed {} => Cite::Changed,
                        Unplaced::FileGone {} => Cite::Gone,
                        Unplaced::HeadMissing {}
                        | Unplaced::BaseMissing {}
                        | Unplaced::Fetching {} => Cite::AsWritten,
                    },
                    Some(Place::File {}) | None => Cite::AsWritten,
                },
            })
            .collect();
        let asks = cx.try_global::<cited::ReviewPrompt>();
        let asks = asks.and_then(|asks| asks.0.as_deref());
        (!cited.is_empty()).then(|| (cited::prompt(own, &pull, &cited, asks), (pull, seen)))
    }
}
