//! The user's own status bar items: keeps the programs in the `statusbar`
//! folder beside the config file running, and serves what they print as the
//! `StatusBar` topic. Only those the config lists for the bar run.
//!
//! One thread owns the items. Programs run while a connection holds the
//! topic and [`Times::linger`] longer, so an app that restarts finds them as
//! they were. While they may run, the thread looks at the folder every
//! [`Times::look`], and otherwise only waits for messages. Without a folder
//! the config file's watcher, which looks around anyway, tells it when
//! there is one ([`StatusBar::look_for_folder`]).
//!
//! A program ([`program`]) prints a line per change. Its reader keeps the
//! newest, and this thread takes one at most every [`Times::gap`], reads it
//! into a picture with the SVG files it names, and publishes the item. So a
//! program can print as fast as it likes, and the last line always arrives.
//!
//! An item that asks for it is told the [`Focus`], where the user is, at
//! every change of it. Its picture is then about the old focus: it goes
//! after [`Times::hold`] unless the program printed again. A line that says
//! which focus it is about is dropped if that isn't the current one.
//!
//! A program that ends is started again: after [`Times::again`] if it ended
//! well with a picture, else after [`Times::first_retry`], doubling up to
//! that. An item starts again only once its last program is gone with all
//! it started, so no two of the same ever run.

mod folder;
mod program;
#[cfg(all(test, unix))]
mod tests;

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use chasm_model::config::{BarEntry, BarMove};
use chasm_model::status_bar::{Asked, Focus, MAX_LINE, MAX_TEXT, Picture, read};
use chasm_protocol::{
    Action, Key, Op, Rejection, Row, StatusItemAct, StatusItemRow, StatusItemState, SubId,
    TopicSnapshot,
};

use self::folder::{Folder, Found};
use self::program::{Printed, Program};
use crate::Shared;
use crate::config::{self, Settings, Stamp};
use crate::publish::out::{Conn, ConnId};

/// How long an action waits for the thread.
const ANSWER: Duration = Duration::from_secs(10);
/// How long the programs have to end when chasmd does, a little over what
/// they are given before they are killed.
const STOP: Duration = Duration::from_secs(5);
/// The most characters of a program's last words in an error.
const LAST_WORDS: usize = 300;

/// What the status bar's thread is told.
pub enum Msg {
    Subscribe {
        conn: Arc<Conn>,
        sub: SubId,
    },
    Unsubscribe {
        conn: ConnId,
        sub: SubId,
    },
    Closed(ConnId),
    /// The config or the folder may have changed. `done` is dropped once
    /// what changed is published.
    Look {
        done: Option<Sender<()>>,
    },
    /// Answered with why it can't be, for the user.
    Click {
        file: String,
        id: String,
        reply: Sender<Result<(), String>>,
    },
    Restart {
        file: String,
        reply: Sender<Result<(), String>>,
    },
    /// Where the user is in the app.
    Focus(Focus),
    /// End every program. `done` is dropped once they are gone.
    Shutdown {
        done: Sender<()>,
    },
    /// Program `run` printed a line, and it is the first not taken.
    Line {
        run: u64,
    },
    /// Program `run` and what it started are gone.
    Ended {
        run: u64,
        status: io::Result<ExitStatus>,
    },
}

/// How long things take.
#[derive(Clone, Copy)]
struct Times {
    /// How long programs run on once nobody looks.
    linger: Duration,
    /// Between two looks at the folder.
    look: Duration,
    /// How long the folder must stay the same before a change counts.
    settle: Duration,
    /// Between two updates of an item.
    gap: Duration,
    /// How long an item's picture stays that is about the focus before.
    hold: Duration,
    /// Until a program that ended well runs again, the longest a failing
    /// one waits, and how long one must run to start over at
    /// `first_retry`.
    again: Duration,
    first_retry: Duration,
    /// How long a changed program must run, without a line, for its failed
    /// item to count as running.
    steady: Duration,
    /// How long one started again after failing must run for that, even if it
    /// prints: a program that prints at once and then breaks off does so
    /// every time.
    proven: Duration,
}

impl Default for Times {
    fn default() -> Self {
        Self {
            linger: Duration::from_secs(10),
            look: config::POLL,
            settle: config::SETTLE,
            gap: Duration::from_millis(100),
            hold: Duration::from_millis(150),
            again: Duration::from_secs(60),
            first_retry: Duration::from_secs(1),
            steady: Duration::from_secs(1),
            proven: Duration::from_secs(10),
        }
    }
}

/// The thread, as the rest of chasmd talks to it.
pub(crate) struct StatusBar {
    tx: Sender<Msg>,
    /// Items are wanted, and there is no folder.
    no_folder: Arc<AtomicBool>,
}

impl StatusBar {
    pub fn channel() -> (Self, Receiver<Msg>) {
        let (tx, rx) = mpsc::channel();
        let no_folder = Arc::default();
        (Self { tx, no_folder }, rx)
    }

    /// Starts the thread, which takes the messages sent to `rx`.
    pub fn spawn(&self, settings: Arc<Settings>, rx: Receiver<Msg>) {
        self.spawn_with(settings, rx, Times::default());
    }

    fn spawn_with(&self, settings: Arc<Settings>, rx: Receiver<Msg>, times: Times) {
        let worker = Worker::new(settings, self.tx.clone(), self.no_folder.clone(), times);
        let spawned = thread::Builder::new()
            .name("chasmd-status-bar".into())
            .spawn(move || worker.run(&rx));
        if let Err(e) = spawned {
            eprintln!("chasmd: cannot start the status bar's thread: {e}");
        }
    }

    pub fn tell(&self, msg: Msg) {
        let _ = self.tx.send(msg);
    }

    /// Has the thread take what the config says now.
    pub fn look(&self) {
        self.tell(Msg::Look { done: None });
    }

    /// [`StatusBar::look`], done once the rows say it, so an action is
    /// answered after them.
    fn look_now(&self) {
        let _ = self.ask::<()>(|done| Msg::Look { done: Some(done) });
    }

    /// Tells the thread once there is a folder, if it waits for one. Called
    /// again and again by the config file's watcher.
    pub fn look_for_folder(&self, settings: &Settings) {
        if self.no_folder.load(Ordering::Relaxed)
            && settings.status_bar_dir().is_some_and(|dir| dir.is_dir())
        {
            self.no_folder.store(false, Ordering::Relaxed);
            self.look();
        }
    }

    /// Ends every program, for good.
    pub fn stop(&self) -> Stopping {
        let (done, ended) = mpsc::channel();
        self.tell(Msg::Shutdown { done });
        Stopping(ended)
    }

    /// Sends the message `ask` makes and waits for its answer.
    fn ask<T>(&self, ask: impl FnOnce(Sender<T>) -> Msg) -> Result<T, RecvTimeoutError> {
        let (tx, rx) = mpsc::channel();
        self.tell(ask(tx));
        rx.recv_timeout(ANSWER)
    }
}

/// Programs being ended by [`StatusBar::stop`].
pub(crate) struct Stopping(Receiver<()>);

impl Stopping {
    /// Waits until none is left.
    pub fn wait(self) {
        // Nothing is sent: the sender goes with the thread.
        let _ = self.0.recv_timeout(STOP + Duration::from_secs(1));
    }
}

/// Carries out `StatusItem`.
pub(crate) fn act(shared: &Arc<Shared>, action: &Action) -> Result<(), Rejection> {
    let Action::StatusItem { file, act } = action else {
        unreachable!("only StatusItem comes here");
    };
    let bar = shared.status_bar();
    let path = program_path(shared, file).ok_or(Rejection::NotFound {})?;
    let bad = |reason| Rejection::BadStatusItem { reason };
    let told = |ask: &dyn Fn(Sender<Result<(), String>>) -> Msg| {
        (bar.ask(ask)
            .unwrap_or_else(|_| Err("Chasm is stopping".to_owned())))
        .map_err(bad)
    };
    match act {
        StatusItemAct::Click { id } => told(&|reply| Msg::Click {
            file: file.clone(),
            id: id.clone(),
            reply,
        }),
        StatusItemAct::Restart {} => told(&|reply| Msg::Restart {
            file: file.clone(),
            reply,
        }),
        StatusItemAct::Remove {} => {
            crate::history_delete::trash(&path).map_err(bad)?;
            // Or a new program of that name would run at once. A file that
            // can't take it is no reason to fail: the program is gone.
            let entry = BarEntry::Program(file.clone());
            if let Err(e) = config::arrange_status_bar(shared, &entry, &BarMove::Hide {}) {
                eprintln!("chasmd: {file} stays in the config's status_bar: {e:?}");
            }
            bar.look_now();
            Ok(())
        }
    }
}

/// Carries out `ArrangeStatusBar`.
pub(crate) fn arrange(shared: &Arc<Shared>, action: &Action) -> Result<(), Rejection> {
    let Action::ArrangeStatusBar { entry, to } = action else {
        unreachable!("only ArrangeStatusBar comes here");
    };
    if let Some(file) = entry.program()
        && !shared.settings.config().status_bar.layout().has(entry)
        && program_path(shared, file).is_none()
    {
        return Err(Rejection::NotFound {});
    }
    config::arrange_status_bar(shared, entry, to)?;
    shared.status_bar().look_now();
    Ok(())
}

/// The path of the program `file` in the `statusbar` folder, if it is
/// there.
fn program_path(shared: &Shared, file: &str) -> Option<PathBuf> {
    let dir = shared.settings.status_bar_dir()?;
    let folder = folder::Reader::default().read(&dir).ok()?;
    folder.items.contains_key(file).then(|| dir.join(file))
}

/// `e` without the number the system gives it.
fn plain(e: &io::Error) -> String {
    let text = e.to_string();
    match text.split_once(" (os error") {
        Some((text, _)) => text.to_owned(),
        None => text,
    }
}

struct Worker {
    settings: Arc<Settings>,
    no_folder: Arc<AtomicBool>,
    subs: Vec<(Arc<Conn>, SubId)>,
    items: BTreeMap<String, Item>,
    /// Where the user is, or was when the last app went; `None` until an
    /// app said.
    focus: Option<Focus>,
    starter: Starter,
    reader: folder::Reader,
    /// The folder as the items follow it.
    folder: Folder,
    /// The folder as last seen, while it differs from `folder`.
    changing: Option<Folder>,
    /// When to look at it again; `None` while programs don't run or there
    /// is none.
    look_at: Option<Instant>,
    /// Whether programs may run.
    awake: bool,
    /// When that ends, with nobody looking.
    leave_at: Option<Instant>,
    /// When to stop waiting for the programs to end, once told to.
    stop_by: Option<Instant>,
    /// Dropped with the thread.
    done: Vec<Sender<()>>,
}

/// What starting a program takes.
struct Starter {
    dir: Option<PathBuf>,
    settings: Arc<Settings>,
    /// This thread's own queue, which programs tell of their lines.
    tx: Sender<Msg>,
    runs: u64,
    times: Times,
}

impl Starter {
    fn start(&mut self, file: &str) -> Result<Program, String> {
        let dir = self.dir.as_deref().ok_or("there is no folder")?;
        let config = self.settings.config();
        let profile = crate::profile::Profile::default_of(&config)?;
        let mut env = crate::watches::runner::lookup_env(&profile)?;
        // So `chasm` in a program is the one matching this chasmd, even if the
        // user's own PATH has another or none, and talks to it.
        if let Some(path) = crate::launch::with_cli_dir(env.get("PATH").map(String::as_str)) {
            env.insert("PATH".to_owned(), path);
        }
        let channel = self.settings.channel().to_owned();
        env.insert(chasm_core::channel::CHANNEL_ENV.to_owned(), channel);
        self.runs += 1;
        Program::start(&dir.join(file), dir, &env, self.runs, &self.tx)
    }
}

impl Worker {
    fn new(
        settings: Arc<Settings>,
        tx: Sender<Msg>,
        no_folder: Arc<AtomicBool>,
        times: Times,
    ) -> Self {
        Self {
            starter: Starter {
                dir: settings.status_bar_dir(),
                settings: settings.clone(),
                tx,
                runs: 0,
                times,
            },
            settings,
            no_folder,
            subs: Vec::new(),
            items: BTreeMap::new(),
            focus: None,
            reader: folder::Reader::default(),
            folder: Folder::default(),
            changing: None,
            look_at: None,
            awake: false,
            leave_at: None,
            stop_by: None,
            done: Vec::new(),
        }
    }

    fn run(mut self, rx: &Receiver<Msg>) {
        // Its own sender keeps the channel open: it ends when told to.
        loop {
            let msg = match self.next() {
                None => rx.recv().ok(),
                Some(at) => rx
                    .recv_timeout(at.saturating_duration_since(Instant::now()))
                    .ok(),
            };
            // Held until what it asked for is published.
            let _done = msg.and_then(|msg| self.handle(msg));
            let now = Instant::now();
            self.step(now);
            if self
                .stop_by
                .is_some_and(|by| self.items.is_empty() || now >= by)
            {
                return;
            }
        }
    }

    /// When there is something to do without being told.
    fn next(&self) -> Option<Instant> {
        let times = self.starter.times;
        (self.items.values().filter_map(|item| item.next(times)))
            .chain(self.look_at)
            .chain(self.leave_at)
            .chain(self.stop_by)
            .min()
    }

    fn handle(&mut self, msg: Msg) -> Option<Sender<()>> {
        let now = Instant::now();
        match msg {
            Msg::Subscribe { conn, sub } => {
                if self.stop_by.is_none() {
                    self.leave_at = None;
                    if !self.awake {
                        self.awake = true;
                        self.look(now, true);
                    }
                    self.step(now);
                    // The snapshot holds the newest line, however soon it
                    // came after the one before.
                    if let Some(dir) = &self.starter.dir {
                        self.items.values_mut().for_each(|item| item.take_line(dir));
                    }
                }
                if conn.subscribe(sub, snapshot(&self.items)) {
                    self.subs.push((conn, sub));
                }
                self.left(now);
            }
            Msg::Unsubscribe { conn, sub } => {
                let at = (self.subs.iter()).position(|(c, s)| c.id == conn && *s == sub);
                if let Some(at) = at {
                    let (conn, sub) = self.subs.remove(at);
                    conn.unsubscribe(sub);
                }
                self.left(now);
            }
            Msg::Closed(conn) => {
                self.subs.retain(|(c, _)| c.id != conn);
                self.left(now);
            }
            Msg::Look { done } => {
                if self.awake {
                    self.look(now, true);
                }
                return done;
            }
            Msg::Click { file, id, reply } => {
                let _ = reply.send(self.click(&file, &id));
            }
            Msg::Restart { file, reply } => {
                let _ = reply.send(match self.items.get_mut(&file) {
                    Some(item) => item.restart(now),
                    // Nobody looks, so it starts anew once somebody does.
                    None => Ok(()),
                });
            }
            Msg::Focus(focus) => {
                if self.focus.as_ref() != Some(&focus) {
                    let hide_at = now + self.starter.times.hold;
                    for item in self.items.values_mut() {
                        item.refocus(&focus, hide_at);
                    }
                    self.focus = Some(focus);
                }
            }
            Msg::Shutdown { done } => {
                self.done.push(done);
                self.stop_by.get_or_insert(now + STOP);
                self.sleep(now);
            }
            Msg::Line { run } => {
                // One that is ending has nothing more to say.
                if let Some(item) = self.item_of(run)
                    && item.program.as_ref().is_some_and(|p| !p.ending)
                {
                    item.unread = true;
                }
            }
            Msg::Ended { run, status } => {
                let times = self.starter.times;
                if let Some(dir) = self.starter.dir.clone()
                    && let Some(item) = self.item_of(run)
                {
                    item.ended(status, &dir, times, now);
                }
            }
        }
        None
    }

    fn item_of(&mut self, run: u64) -> Option<&mut Item> {
        (self.items.values_mut()).find(|item| item.program.as_ref().is_some_and(|p| p.run == run))
    }

    /// Lets the programs run only a little longer if nobody looks now.
    fn left(&mut self, now: Instant) {
        if !self.subs.is_empty() || !self.awake {
            self.leave_at = None;
        } else if self.leave_at.is_none() {
            self.leave_at = Some(now + self.starter.times.linger);
        }
    }

    /// Ends every program.
    fn sleep(&mut self, now: Instant) {
        self.awake = false;
        self.leave_at = None;
        self.look_at = None;
        self.changing = None;
        self.folder = Folder::default();
        self.no_folder.store(false, Ordering::Relaxed);
        for item in self.items.values_mut() {
            item.place(None, false, now);
        }
    }

    fn click(&self, file: &str, id: &str) -> Result<(), String> {
        if id.chars().count() > MAX_TEXT {
            return Err("nothing in it is called that".to_owned());
        }
        let program = self.items.get(file).and_then(|item| item.program.as_ref());
        let program = program.ok_or("it isn't running")?;
        let mut line = serde_json::json!({ "click": id }).to_string();
        line.push('\n');
        program.write(line.into_bytes()).map_err(str::to_owned)
    }

    /// Looks at the folder and the config, and has the items follow a
    /// change that has settled, or any if `at_once`.
    fn look(&mut self, now: Instant, at_once: bool) {
        let times = self.starter.times;
        self.look_at = Some(now + times.look);
        let Some(dir) = self.starter.dir.clone() else {
            self.look_at = None;
            return;
        };
        // One that can't be read now changes nothing.
        if let Ok(seen) = self.reader.read(&dir) {
            if seen == self.folder {
                self.changing = None;
            } else if at_once || self.changing.as_ref() == Some(&seen) {
                self.changing = None;
                self.folder = seen;
            } else {
                self.changing = Some(seen);
                self.look_at = Some(now + times.settle);
            }
        }
        self.follow(now);
        for item in self.items.values_mut() {
            item.look_at_drawings(&dir);
        }
        if !self.folder.exists && self.changing.is_none() {
            self.look_at = None;
            self.no_folder.store(true, Ordering::Relaxed);
        }
    }

    /// Has the items follow `folder` and the config.
    fn follow(&mut self, now: Instant) {
        let layout = self.settings.config().status_bar.layout();
        for (file, found) in &self.folder.items {
            let item = (self.items.entry(file.clone()))
                .or_insert_with(|| Item::new(file, self.starter.dir.as_deref(), &self.focus));
            item.place(Some(found), !layout.has_program(file), now);
        }
        for (file, item) in &mut self.items {
            if !self.folder.items.contains_key(file) {
                item.place(None, false, now);
            }
        }
    }

    /// Does what is due, and publishes what changed.
    fn step(&mut self, now: Instant) {
        if self.leave_at.is_some_and(|at| now >= at) {
            self.sleep(now);
        }
        if self.look_at.is_some_and(|at| now >= at) {
            self.look(now, false);
        }
        let mut ops = Vec::new();
        for item in self.items.values_mut() {
            ops.extend(item.step(&mut self.starter, now));
        }
        (self.items).retain(|_, item| item.found.is_some() || item.program.is_some());
        if ops.is_empty() {
            return;
        }
        let items = &self.items;
        self.subs.retain(|(conn, sub)| {
            conn.push_ops(*sub, ops.clone(), || snapshot(items))
                .is_some()
        });
        self.left(now);
    }
}

fn snapshot(items: &BTreeMap<String, Item>) -> TopicSnapshot {
    let shown = items.values().filter(|item| item.found.is_some());
    TopicSnapshot::StatusBar {
        rows: shown
            .map(|item| Row::StatusItem(Box::new(item.row.clone())))
            .collect(),
    }
}

struct Item {
    /// `None` once its file is gone, while its program ends.
    found: Option<Found>,
    /// The config doesn't list it for the bar.
    off: bool,
    row: StatusItemRow,
    /// The row as clients have it.
    shown: Option<StatusItemRow>,
    /// When that was published; `None` if the next may be at once.
    shown_at: Option<Instant>,
    /// Where the user is.
    focus: Option<Focus>,
    /// Its program asked for that.
    asks: bool,
    /// The focus the picture is about, if its program asks.
    about: Option<Focus>,
    /// When the picture goes, which is about another focus.
    hide_at: Option<Instant>,
    program: Option<Program>,
    /// When to kill the program, which is ending.
    kill_at: Option<Instant>,
    /// When to start one, once none is left.
    start_at: Option<Instant>,
    /// When its program, started after a failure, counts as running.
    steady_at: Option<Instant>,
    /// How often in a row it failed.
    fails: u32,
    /// Its program has a line to take.
    unread: bool,
    /// Its program printed a line that could be read.
    drew: bool,
    /// The newest line couldn't be read, which `row`'s warnings say.
    garbled: bool,
    /// The line `row`'s picture was read from, if it names files.
    line: Option<String>,
    /// Those files, as they were when they were read.
    drawings: HashMap<PathBuf, Stamp>,
}

impl Item {
    fn new(file: &str, dir: Option<&Path>, focus: &Option<Focus>) -> Self {
        let path = dir.map(|dir| dir.join(file)).unwrap_or_default();
        Self {
            found: None,
            off: false,
            row: StatusItemRow {
                file: file.to_owned(),
                path: path.display().to_string(),
                state: StatusItemState::Off {},
                picture: None,
                printed_ms: None,
                warnings: Vec::new(),
            },
            shown: None,
            shown_at: None,
            focus: focus.clone(),
            asks: false,
            about: None,
            hide_at: None,
            program: None,
            kill_at: None,
            start_at: None,
            steady_at: None,
            fails: 0,
            unread: false,
            drew: false,
            garbled: false,
            line: None,
            drawings: HashMap::new(),
        }
    }

    /// Follows its file, which is gone with `None`, and whether the bar has
    /// it. A change of either ends its program, and starts it if it can run.
    fn place(&mut self, found: Option<&Found>, off: bool, now: Instant) {
        if self.found.as_ref() == found && self.off == off {
            return;
        }
        self.found = found.cloned();
        self.off = off;
        self.end(now);
        self.fails = 0;
        self.start_at = None;
        let Some(found) = found else {
            self.clear();
            return;
        };
        if off {
            self.clear();
        } else if let Some(problem) = &found.problem {
            self.row.state = StatusItemState::Failed {
                error: problem.clone(),
                stderr: None,
                again_ms: None,
            };
        } else {
            self.start_at = Some(now);
            if self.row.state == (StatusItemState::Off {}) {
                let since_ms = crate::now_ms();
                self.row.state = StatusItemState::Running { since_ms };
            }
        }
    }

    fn clear(&mut self) {
        self.row.state = StatusItemState::Off {};
        self.row.picture = None;
        self.row.printed_ms = None;
        self.row.warnings = Vec::new();
        self.forget();
    }

    /// Forgets what the picture was read from.
    fn forget(&mut self) {
        self.about = None;
        self.hide_at = None;
        self.line = None;
        self.drawings = HashMap::new();
    }

    /// The user went to `focus`. A picture about another goes at `hide_at`.
    fn refocus(&mut self, focus: &Focus, hide_at: Instant) {
        self.focus = Some(focus.clone());
        if self.asks {
            // What it printed so far is about the focus before.
            self.unread = false;
            if let Some(program) = &self.program {
                program.take_line();
            }
            self.tell();
            // The answer doesn't wait for the gap.
            self.shown_at = None;
        }
        if self.about.is_none() || self.about == self.focus {
            self.hide_at = None;
        } else {
            self.hide_at.get_or_insert(hide_at);
        }
    }

    /// Writes the focus to its program.
    fn tell(&self) {
        if let (Some(program), Some(focus)) = (&self.program, &self.focus) {
            // Its keys in their order, for who reads it.
            let focus = serde_json::to_string(focus).expect("only texts");
            // One that doesn't read misses it, and its picture goes.
            let _ = program.write(format!("{{\"focus\":{focus}}}\n").into_bytes());
        }
    }

    /// Hides the item, whose picture is about another focus.
    fn hide(&mut self) {
        self.forget();
        self.row.picture = Some(Box::new(Picture::default()));
        // A line that couldn't be read says why there is no picture.
        if !self.garbled {
            self.row.warnings =
                vec!["hidden until it prints a line for where the user went".to_owned()];
        }
        self.shown_at = None;
    }

    fn restart(&mut self, now: Instant) -> Result<(), String> {
        if self.off {
            return Err("it isn't in the status bar".to_owned());
        }
        if let Some(problem) = self.found.as_ref().and_then(|f| f.problem.clone()) {
            return Err(problem);
        }
        self.end(now);
        self.fails = 0;
        self.start_at = Some(now);
        Ok(())
    }

    fn end(&mut self, now: Instant) {
        self.unread = false;
        self.steady_at = None;
        if let Some(program) = self.program.as_mut().filter(|p| !p.ending) {
            program.end();
            self.kill_at = Some(now + program::GRACE);
        }
    }

    /// When it has something to do.
    fn next(&self, times: Times) -> Option<Instant> {
        let update = self.shown.as_ref() != self.wanted() || self.unread;
        let start = self.start_at.filter(|_| self.program.is_none());
        [
            self.kill_at,
            start,
            self.steady_at,
            self.hide_at,
            update.then(|| self.update_at(times)),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// The row clients should have.
    fn wanted(&self) -> Option<&StatusItemRow> {
        self.found.as_ref().map(|_| &self.row)
    }

    /// The soonest it may be published again.
    fn update_at(&self, times: Times) -> Instant {
        self.shown_at
            .map_or_else(Instant::now, |shown| shown + times.gap)
    }

    /// Does what is due, and returns the change to publish.
    fn step(&mut self, starter: &mut Starter, now: Instant) -> Option<Op> {
        if self.kill_at.is_some_and(|at| now >= at) {
            self.kill_at = None;
            if let Some(program) = &self.program {
                program.kill();
            }
        }
        if self.start_at.is_some_and(|at| now >= at) && self.program.is_none() {
            self.start(starter, now);
        }
        if self.steady_at.is_some_and(|at| now >= at) {
            self.runs();
        }
        if self.found.is_none() {
            self.shown.take()?;
            self.shown_at = None;
            let file = self.row.file.clone();
            return Some(Op::Remove(Key::StatusItem { file }));
        }
        let mut hid = false;
        if self.hide_at.is_some_and(|at| now >= at) {
            if let Some(dir) = &starter.dir {
                self.take_line(dir);
            }
            if self.hide_at.is_some() {
                self.hide();
                hid = true;
            }
        }
        if self.shown_at.is_some() && now < self.update_at(starter.times) {
            return None;
        }
        if let Some(dir) = &starter.dir {
            self.take_line(dir);
        }
        if self.shown.as_ref() == Some(&self.row) {
            return None;
        }
        self.shown = Some(self.row.clone());
        // The answer an item is hidden for doesn't wait for the gap.
        self.shown_at = (!hid).then_some(now);
        Some(Op::Upsert(Box::new(Row::StatusItem(Box::new(
            self.row.clone(),
        )))))
    }

    fn start(&mut self, starter: &mut Starter, now: Instant) {
        self.start_at = None;
        self.drew = false;
        self.asks = false;
        match starter.start(&self.row.file) {
            Ok(program) => {
                self.program = Some(program);
                // One that keeps failing doesn't look well in between.
                match self.row.state {
                    StatusItemState::Failed { .. } => {
                        self.steady_at = Some(match self.fails {
                            0 => now + starter.times.steady,
                            _ => now + starter.times.proven,
                        });
                    }
                    _ => self.runs(),
                }
            }
            Err(error) => self.failed(error, None, starter.times, now),
        }
    }

    /// Its program runs, as far as anyone can tell. `fails` stays, so one
    /// that breaks off later is still tried ever less often.
    fn runs(&mut self) {
        self.steady_at = None;
        if let Some(program) = &self.program {
            let since_ms = program.since_ms;
            self.row.state = StatusItemState::Running { since_ms };
        }
    }

    fn ended(&mut self, status: io::Result<ExitStatus>, dir: &Path, times: Times, now: Instant) {
        self.take_line(dir);
        self.kill_at = None;
        self.steady_at = None;
        self.unread = false;
        // One that was told to end is followed by what comes next.
        let Some(program) = self.program.take().filter(|p| !p.ending) else {
            return;
        };
        if now.duration_since(program.started) >= times.again {
            self.fails = 0;
        }
        let well = status.as_ref().is_ok_and(ExitStatus::success);
        if well && self.drew {
            self.fails = 0;
            self.start_at = Some(now + times.again);
            self.row.state = StatusItemState::Waiting {
                again_ms: in_ms(times.again),
            };
            return;
        }
        let stderr = program.stderr();
        let mut error = match &status {
            Ok(_) if well => match self.row.warnings.first() {
                Some(warning) => format!("ended without a line to show: {warning}"),
                None => "ended without printing a line".to_owned(),
            },
            Ok(status) => how_it_ended(*status),
            Err(e) => plain(e),
        };
        let last = stderr.as_deref().and_then(|text| text.lines().last());
        if !well && let Some(last) = last {
            error.push_str(": ");
            error.extend(last.trim().chars().take(LAST_WORDS));
        }
        self.failed(error, stderr, times, now);
    }

    fn failed(&mut self, error: String, stderr: Option<String>, times: Times, now: Instant) {
        let wait = (times.first_retry)
            .saturating_mul(1 << self.fails.min(16))
            .min(times.again);
        self.fails += 1;
        self.start_at = Some(now + wait);
        self.row.state = StatusItemState::Failed {
            error,
            stderr,
            again_ms: Some(in_ms(wait)),
        };
    }

    /// Reads the program's newest line, if it has a new one.
    fn take_line(&mut self, dir: &Path) {
        if !std::mem::take(&mut self.unread) {
            return;
        }
        let taken = self.program.as_ref().filter(|p| !p.ending);
        let Some((printed, at_ms)) = taken.and_then(Program::take_line) else {
            return;
        };
        let garbled = std::mem::replace(&mut self.garbled, true);
        let Printed::Line(bytes) = printed else {
            self.row.warnings = vec![format!(
                "the line is over {} KB, the most it can be",
                MAX_LINE / 1024
            )];
            return;
        };
        let (line, whole) = match String::from_utf8(bytes) {
            Ok(line) => (line, true),
            Err(e) => (String::from_utf8_lossy(e.as_bytes()).into_owned(), false),
        };
        match self.draw(&line, dir) {
            Ok(None) => {
                self.garbled = garbled;
                return;
            }
            Ok(Some(warnings)) => {
                self.about = self.focus.clone().filter(|_| self.asks);
                self.hide_at = None;
                self.row.warnings = warnings;
                self.row.printed_ms = Some(at_ms);
                self.line = (!self.drawings.is_empty()).then_some(line);
                self.drew = true;
                self.garbled = false;
                if self.fails == 0 {
                    self.runs();
                }
            }
            Err(e) => self.row.warnings = vec![e],
        }
        if !whole {
            let warning = "some of the line isn't UTF-8 text".to_owned();
            self.row.warnings.push(warning);
        }
    }

    /// Reads `line` into the item's picture and returns its warnings. One
    /// that can't be read, or is about another focus, with `None`, leaves
    /// the picture as it is.
    fn draw(&mut self, line: &str, dir: &Path) -> Result<Option<Vec<String>>, String> {
        let drawings = RefCell::new(HashMap::new());
        let reading = read(line, &|name| {
            let path = dir.join(name);
            // Taken first, so a change while it is read is seen.
            let stamp = Stamp::of(&path);
            drawings.borrow_mut().entry(path.clone()).or_insert(stamp);
            folder::read_svg(&path)
        })?;
        if let Some(asked) = reading.focus {
            if !std::mem::replace(&mut self.asks, true) {
                self.tell();
            }
            if let (Asked::About(about), Some(focus)) = (asked, &self.focus)
                && about != *focus
            {
                return Ok(None);
            }
        }
        self.row.picture = Some(Box::new(reading.picture));
        self.drawings = drawings.into_inner();
        Ok(Some(reading.warnings))
    }

    /// Draws its line again if a file it names has changed.
    fn look_at_drawings(&mut self, dir: &Path) {
        let changed = |(path, then): (&PathBuf, &Stamp)| Stamp::of(path) != *then;
        if !self.drawings.iter().any(changed) {
            return;
        }
        let Some(line) = self.line.take() else {
            return;
        };
        if let Ok(Some(warnings)) = self.draw(&line, dir)
            && !self.garbled
        {
            self.row.warnings = warnings;
        }
        self.line = Some(line);
    }
}

/// The time `wait` from now, in milliseconds since the epoch.
fn in_ms(wait: Duration) -> i64 {
    crate::now_ms() + wait.as_millis() as i64
}

/// How a program that didn't end well ended, for the user.
fn how_it_ended(status: ExitStatus) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return match signal {
                libc::SIGSEGV | libc::SIGBUS | libc::SIGILL | libc::SIGABRT | libc::SIGFPE => {
                    format!("crashed (signal {signal})")
                }
                _ => format!("was stopped by signal {signal}"),
            };
        }
    }
    match status.code() {
        Some(code) => format!("exited with {code}"),
        None => status.to_string(),
    }
}
