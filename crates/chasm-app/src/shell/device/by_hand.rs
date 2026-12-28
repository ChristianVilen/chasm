//! What the user does to the device from the pane other than on its screen:
//! launching the app again, opening a link, setting how it looks, and
//! dropping photos on it.
//!
//! chasmd does it all ([`ask`]), and gives the user control where that is as
//! good as a touch. How it went is told in the line under the device, or in
//! the window where that line has something else to say.

use std::path::{Path, PathBuf};
use std::time::Duration;

use chasm_editor::Editor;
use chasm_protocol::{
    DEVICE_LINK_MAX, DEVICE_OLDER, DEVICE_TEXT_SIZE, DeviceAppearance, DeviceInput, DeviceMedia,
    DeviceOutcome, DeviceReport, DeviceSetting, DeviceSettings, DeviceVerb,
};
use gpui::{
    AppContext as _, Context, Entity, ExternalPaths, FocusHandle, Focusable as _, SharedString,
    Task, Window,
};

use super::inspect::{NoAnswer, ask};
use super::lease::Tone;
use super::phase::Phase;
use super::waiting::{Batch, Why};
use super::{DeviceEvent, DevicePane};
use crate::style;

/// How long a link or a launch may take, with an agent's action to end first.
const ACTS: Duration = Duration::from_secs(90);
/// How long a setting may take.
const SETS: Duration = Duration::from_secs(30);
/// How long one lot of photos and videos may take, which is longer than
/// chasmd waits for it.
const ADDS: Duration = Duration::from_secs(480);
/// How long it is told what was done, and what couldn't be.
const GOOD: Duration = Duration::from_secs(5);
const BAD: Duration = Duration::from_secs(10);
/// How long a saved video is told of: there is a button to reach.
const SAVED: Duration = Duration::from_secs(10);

/// What is said of a device that is too old for what was asked.
const REOPEN_TO_USE: &str = "Reopen the device to use what's new in this Chasm";

/// What the names of folders with copies of dropped files begin with.
const COPIES: &str = "dropped-";
/// How old such a folder is that nothing reads anymore: chasmd may still be
/// at the files of an app that quit.
pub(super) const OLD: Duration = Duration::from_secs(60 * 60);

/// Removes the copies of dropped files that an app left as it quit before
/// they were added.
pub(crate) fn remove_old_copies(runtime_dir: &Path, data_dir: &Path) {
    super::waiting::remove_old(data_dir);
    let is_old = |entry: &std::fs::DirEntry| {
        let changed = entry.metadata().and_then(|about| about.modified());
        changed.is_ok_and(|at| at.elapsed().is_ok_and(|age| age > OLD))
    };
    let entries = std::fs::read_dir(runtime_dir)
        .into_iter()
        .flatten()
        .flatten();
    for entry in entries {
        if entry.file_name().to_string_lossy().starts_with(COPIES)
            && is_old(&entry)
            && let Err(why) = std::fs::remove_dir_all(entry.path())
        {
            eprintln!("chasm-app: cannot remove copies of dropped files: {why}");
        }
    }
}

/// How something went, or that it goes on.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Told {
    pub says: SharedString,
    /// The same in ever fewer words, for where there is no room for it.
    pub shorter: Vec<SharedString>,
    pub failed: bool,
}

/// A row of the pane that says how something went, where the line under the
/// device can't or would cover nothing better.
#[derive(Default)]
pub(super) struct Notice {
    pub told: Option<Told>,
    /// It comes with a button that closes the device and opens it again.
    pub reopens: bool,
    /// It comes with a button that shows this file.
    pub file: Option<PathBuf>,
    _clears: Option<Task<()>>,
}

#[derive(Clone, Copy)]
pub(super) enum Row {
    /// What came of saving a video.
    Saved,
    /// Why dropped files weren't taken.
    Refused,
}

/// The card that a link is opened from.
pub(super) struct Link {
    pub editor: Entity<Editor>,
    pub open: bool,
    /// Why the last one couldn't be opened.
    pub error: Option<SharedString>,
    /// The link is on its way.
    pub opening: Option<u64>,
    /// The last one that was opened.
    last: Option<String>,
    /// Where the keys were as the card was asked for.
    from: Option<FocusHandle>,
}

pub(super) struct ByHand {
    pub link: Link,
    /// What goes on, each with its number.
    doing: Vec<(u64, SharedString)>,
    relaunching: Option<u64>,
    /// How many lots of photos are being added. chasmd takes one at a time.
    adding: u32,
    told: Option<Told>,
    clears: Option<Task<()>>,
    next: u64,
    /// The files that wait for the device to be ready, by where they were
    /// dropped from.
    pub waiting: Vec<PathBuf>,
    /// Those of them that are being copied.
    saving: Vec<PathBuf>,
    /// The files that are held over the pane, by what they are.
    pub over: Option<Dropped>,
    pub saved: Notice,
    pub refused: Notice,
}

impl ByHand {
    pub fn new(cx: &mut Context<DevicePane>) -> Self {
        let looks = |_: &gpui::App| chasm_editor::EditorStyle {
            font: gpui::font(chasm_editor::platform::mono()),
            // All of it is to be checked before it is opened.
            grow_rows: Some((1, 10)),
            ..chasm_ui::theme::Palette::current().inline_editor_style(style::ty::LABEL)
        };
        let editor = cx.new(|cx| chasm_ui::theme::editor("", looks, cx));
        editor.update(cx, |editor, cx| {
            editor.set_placeholder("https:// or myapp://", cx)
        });
        Self {
            link: Link {
                editor,
                open: false,
                error: None,
                opening: None,
                last: None,
                from: None,
            },
            doing: Vec::new(),
            relaunching: None,
            adding: 0,
            told: None,
            clears: None,
            next: 1,
            waiting: Vec::new(),
            saving: Vec::new(),
            over: None,
            saved: Notice::default(),
            refused: Notice::default(),
        }
    }

    pub fn notice(&mut self, row: Row) -> &mut Notice {
        match row {
            Row::Saved => &mut self.saved,
            Row::Refused => &mut self.refused,
        }
    }

    /// What there is to say of it now.
    pub fn says(&self) -> Option<Told> {
        self.told.clone().or_else(|| {
            let (_, says) = self.doing.last()?;
            Some(Told {
                says: says.clone(),
                shorter: Vec::new(),
                failed: false,
            })
        })
    }
}

/// Files dropped on the pane, for as far as their names tell.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Dropped {
    photos: Vec<PathBuf>,
    videos: Vec<PathBuf>,
    others: Vec<String>,
}

impl Dropped {
    pub fn of(paths: &[PathBuf]) -> Self {
        let mut all = Self::default();
        for path in paths {
            match DeviceMedia::of(&path.to_string_lossy()) {
                Some(DeviceMedia::Photo) => all.photos.push(path.clone()),
                Some(DeviceMedia::Video) => all.videos.push(path.clone()),
                None => all.others.push(name(path)),
            }
        }
        all
    }

    pub fn is_empty(&self) -> bool {
        self.photos.is_empty() && self.videos.is_empty()
    }

    /// Such as `2 photos and a video`.
    fn what(&self) -> String {
        counted(self.photos.len(), self.videos.len())
    }

    /// What to do where it isn't known which were added.
    fn may_be_in(&self) -> String {
        match self.photos.len() + self.videos.len() {
            1 => "Look in Photos before you add it again: it may be there".to_owned(),
            _ => format!(
                "Look in Photos before you add them again: some of the {} may be there",
                self.what()
            ),
        }
    }

    /// What dropping them does.
    pub fn offers(&self) -> String {
        match self.is_empty() {
            true => "Only photos and videos can be added".to_owned(),
            false => format!("Add {} to Photos", self.what()),
        }
    }
}

fn counted(photos: usize, videos: usize) -> String {
    let some = |n: usize, what: &str| match n {
        0 => None,
        1 => Some(format!("1 {what}")),
        n => Some(format!("{n} {what}s")),
    };
    let both = [some(photos, "photo"), some(videos, "video")];
    both.into_iter().flatten().collect::<Vec<_>>().join(" and ")
}

pub(super) fn name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

/// Files named before the others are only counted, where room is short.
const NAMED: usize = 8;

/// Says something of each of `names`.
fn of_each(names: &[String], one: &str, many: &str) -> Option<String> {
    match names {
        [] => None,
        [name] => Some(format!("{name} {one}")),
        names => Some(format!("{} {many}", listed(names, names.len()))),
    }
}

/// The first `most` of `names`, and how many more there are.
fn listed(names: &[String], most: usize) -> String {
    match names.len().saturating_sub(most) {
        0 => match names {
            [before @ .., last] if !before.is_empty() => {
                format!("{} and {last}", before.join(", "))
            }
            names => names.concat(),
        },
        more => format!("{} and {more} more", names[..most].join(", ")),
    }
}

/// `name` in at most `most` characters, with its end, which has its kind.
fn short_name(name: &str, most: usize) -> String {
    let count = name.chars().count();
    if count <= most {
        return name.to_owned();
    }
    let (start, end) = (most - most / 2 - 1, count - most / 2);
    let part = |from, to| name.chars().skip(from).take(to - from).collect::<String>();
    format!("{}…{}", part(0, start), part(end, count))
}

/// What came of `dropped`, of which those named in `left` weren't added, and
/// `why` if that is known, or whether the device `closed`. Those in `unread`
/// couldn't be read, and aren't among them.
fn outcome(
    dropped: &Dropped,
    left: &[String],
    unread: &[String],
    why: Option<SharedString>,
    closed: bool,
) -> Told {
    let mut left_by_name = left.to_vec();
    let mut came = |files: &[PathBuf]| {
        let is_left = |file: &&PathBuf| {
            let at = left_by_name.iter().position(|l| *l == name(file));
            at.map(|at| left_by_name.swap_remove(at)).is_none()
        };
        files.iter().filter(is_left).count()
    };
    let (photos, videos) = (came(&dropped.photos), came(&dropped.videos));
    let added =
        (photos + videos > 0).then(|| format!("Added {} to Photos", counted(photos, videos)));
    let failed = added.is_none() || !left.is_empty() || !unread.is_empty();
    let why = why.filter(|_| added.is_none()).map(|why| why.to_string());
    let missing: Vec<_> = [left, unread, &dropped.others].concat();
    // What a close cut off may be most of many.
    let cut = closed && added.is_some() && left.len() > 2;
    let shorter = match &why {
        _ if missing.is_empty() => Vec::new(),
        _ if cut && unread.is_empty() && dropped.others.is_empty() => vec![
            format!(
                "Added {}. {} not added",
                counted(photos, videos),
                left.len()
            )
            .into(),
        ],
        Some(why) if dropped.others.is_empty() => vec![why.clone().into()],
        Some(why) => {
            let others = listed(&dropped.others, 2);
            vec![
                format!("{why}. Not added: {others}").into(),
                why.clone().into(),
            ]
        }
        None => {
            let short: Vec<_> = missing.iter().map(|name| short_name(name, 16)).collect();
            let what = counted(photos, videos);
            let of = |names: &[String], most| format!("Not added: {}", listed(names, most));
            let counted = (added.iter()).map(|_| format!("Added {what}. {}", of(&missing, NAMED)));
            let alone = [
                of(&missing, NAMED),
                of(&short, NAMED),
                of(&short, 2),
                of(&short, 1),
            ];
            let mut all: Vec<_> = counted.chain(alone).map(Into::into).collect();
            all.dedup();
            all
        }
    };
    let left = why.or_else(|| {
        if cut {
            return Some(format!(
                "{} others couldn't be added: the device closed",
                left.len()
            ));
        }
        let left = of_each(left, "couldn't be added", "couldn't be added")?;
        Some(match closed {
            true => format!("{left}: the device closed"),
            false => left,
        })
    });
    let unread = of_each(unread, "couldn't be read", "couldn't be read");
    let others = of_each(
        &dropped.others,
        "isn't a photo or a video",
        "aren't photos or videos",
    );
    let all: Vec<_> = [added, left, unread, others]
        .into_iter()
        .flatten()
        .collect();
    Told {
        says: all.join(". ").into(),
        shorter,
        failed,
    }
}

/// Whether photos may have been added, and which isn't known.
fn may_be_added(answer: &Answer) -> bool {
    match answer {
        Ok(report) => report.outcome == DeviceOutcome::Unsure && report.left_out.is_empty(),
        Err(why) => matches!(why, NoAnswer::Lost(_)),
    }
}

/// Copies `files` into `dir`, each by its name. chasmd may not be allowed to
/// read where they are, as the Desktop, while the user gave them to the app.
/// Returns the copies, and the names of those that couldn't be read.
pub(super) fn copies(files: &[PathBuf], dir: &Path) -> (Vec<String>, Vec<String>) {
    let (mut copied, mut left) = (Vec::new(), Vec::new());
    for (at, file) in files.iter().enumerate() {
        let name = name(file);
        // Two of one name may come from two folders.
        let own = dir.join(at.to_string());
        let to = own.join(&name);
        let copy = std::fs::metadata(file)
            .and_then(|about| match about.is_file() {
                true => std::fs::create_dir(&own),
                false => Err(std::io::ErrorKind::InvalidInput.into()),
            })
            .and_then(|()| std::fs::copy(file, &to));
        match copy {
            Ok(_) => copied.push(to.to_string_lossy().into_owned()),
            Err(why) => {
                eprintln!(
                    "chasm-app: cannot copy {} for the device: {why}",
                    file.display()
                );
                left.push(name);
            }
        }
    }
    (copied, left)
}

/// `text` if it is a link and nothing else, of whatever length: one with a
/// scheme that an app may open. What only looks like one, as
/// `localhost:3000`, isn't.
fn link_in(text: &str) -> Option<&str> {
    let text = text.trim();
    if text.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let (scheme, rest) = text.split_once(':')?;
    let of_scheme = |c: char| c.is_ascii_alphanumeric() || "+-.".contains(c);
    if !scheme.starts_with(|c: char| c.is_ascii_alphabetic()) || !scheme.chars().all(of_scheme) {
        return None;
    }
    let is_link = match scheme.to_ascii_lowercase().as_str() {
        "file" | "javascript" | "data" | "blob" | "about" => false,
        "mailto" | "tel" | "sms" | "facetime" => !rest.is_empty(),
        _ => rest.len() > 2 && rest.starts_with("//"),
    };
    is_link.then_some(text)
}

/// The settings that bring a device back to how a new one is, each with what
/// people call it.
pub(super) fn to_defaults(now: &DeviceSettings) -> Vec<(&'static str, DeviceSetting)> {
    let light = DeviceAppearance::Light;
    let dark = now.appearance.is_some_and(|is| is != light);
    let sized = (now.text_size.as_ref()).is_some_and(|size| size != DEVICE_TEXT_SIZE);
    let to = DEVICE_TEXT_SIZE.to_owned();
    [
        dark.then_some(("appearance", DeviceSetting::Appearance { to: light })),
        sized.then_some(("text size", DeviceSetting::TextSize { to })),
        (now.location.is_some()).then_some(("location", DeviceSetting::Location { to: None })),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn to_set(setting: DeviceSetting) -> DeviceVerb {
    DeviceVerb::Set {
        setting,
        expect: None,
        limit_ms: None,
    }
}

type Answer = Result<Box<DeviceReport>, NoAnswer>;

/// The files for chasmd to add, the names of those that couldn't be read, and
/// what to do with the copies, told whether chasmd may be at them still.
type Prepared = (Vec<String>, Vec<String>, Box<dyn FnOnce(bool)>);

/// What becomes of photos that are dropped on the pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Takes {
    Now,
    /// Once the device is ready.
    Later,
    /// And why.
    No(&'static str),
}

impl DevicePane {
    /// Has chasmd do each of `verbs` as the user's own doing, whatever becomes
    /// of the others, and goes on with the answers.
    fn do_all_by_hand(
        &self,
        verbs: Vec<DeviceVerb>,
        patience: Duration,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Vec<Answer>, &mut Context<Self>) + 'static,
    ) {
        let (paths, worktree) = (self.paths.clone(), self.worktree.clone());
        let answers = cx.background_spawn(async move {
            let ask = |verb| ask(&paths, worktree.clone(), true, verb, patience);
            verbs.into_iter().map(ask).collect()
        });
        cx.spawn(async move |this, cx| {
            let answers = answers.await;
            let _ = this.update(cx, |this, cx| then(this, answers, cx));
        })
        .detach();
    }

    fn do_by_hand(
        &self,
        verb: DeviceVerb,
        patience: Duration,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Answer, &mut Context<Self>) + 'static,
    ) {
        self.do_all_by_hand(vec![verb], patience, cx, |this, answers, cx| {
            if let Some(answer) = answers.into_iter().next() {
                then(this, answer, cx);
            }
        });
    }

    /// Why what was asked wasn't done, or `None` if it was. `what` says so
    /// where nothing better is known.
    fn why_not(&self, answer: &Answer, what: &str) -> Option<SharedString> {
        let report = match answer {
            Ok(report) => report,
            Err(why) => {
                eprintln!("chasm-app: {what}: {why}");
                return Some(what.to_owned().into());
            }
        };
        match report.outcome {
            DeviceOutcome::Done => None,
            _ if !self.phase().is_live() => Some(format!("{what}: the device closed").into()),
            _ if report.message.is_empty() => Some(what.to_owned().into()),
            _ => Some(report.message.trim_end_matches('.').to_owned().into()),
        }
    }

    fn begin_doing(&mut self, says: impl Into<SharedString>, cx: &mut Context<Self>) -> u64 {
        let id = self.by_hand.next;
        self.by_hand.next += 1;
        self.by_hand.doing.push((id, says.into()));
        self.by_hand.told = None;
        cx.notify();
        id
    }

    fn end_doing(&mut self, id: u64, cx: &mut Context<Self>) {
        self.by_hand.doing.retain(|(doing, _)| *doing != id);
        cx.notify();
    }

    /// Whether the line under the device is there to tell how something went.
    fn tells_by_hand(&self) -> bool {
        self.shown && self.phase().is_live() && !self.held_still() && self.told.ask.is_none()
    }

    /// Tells how something went.
    fn say_by_hand(&mut self, told: Told, cx: &mut Context<Self>) {
        cx.notify();
        if told.says.contains(DEVICE_OLDER) && self.shown && self.phase().is_live() {
            return self.offer_reopen(cx);
        }
        if !self.tells_by_hand() {
            return cx.emit(match told.failed {
                true => DeviceEvent::Failed(told.says),
                false => DeviceEvent::Done(told.says),
            });
        }
        let lasts = if told.failed { BAD } else { GOOD };
        self.by_hand.told = Some(told);
        self.by_hand.clears = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(lasts).await;
            let _ = this.update(cx, |this, cx| {
                this.by_hand.told = None;
                cx.notify();
            });
        }));
    }

    /// Says that the open device is too old for what was asked, until the
    /// user reopens it or closes the row.
    fn offer_reopen(&mut self, cx: &mut Context<Self>) {
        // All of it on two lines rather than less on one, so it is its own
        // first stand-in.
        let told = Told {
            says: REOPEN_TO_USE.into(),
            shorter: vec![REOPEN_TO_USE.into(), "Reopen to use this".into()],
            failed: false,
        };
        self.post(Row::Refused, told, None, cx);
        self.by_hand.refused.reopens = true;
    }

    fn say_failed(&mut self, says: impl Into<SharedString>, cx: &mut Context<Self>) {
        let says = says.into();
        let shorter = Vec::new();
        self.say_by_hand(
            Told {
                says,
                shorter,
                failed: true,
            },
            cx,
        );
    }

    /// Says `told` in a row of the pane, until it is closed or for `lasts`.
    fn post(&mut self, row: Row, told: Told, lasts: Option<Duration>, cx: &mut Context<Self>) {
        let clears = lasts.map(|lasts| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(lasts).await;
                let _ = this.update(cx, |this, cx| {
                    this.by_hand.notice(row).told = None;
                    cx.notify();
                });
            })
        });
        let told = Some(told);
        *self.by_hand.notice(row) = Notice {
            told,
            reopens: false,
            file: None,
            _clears: clears,
        };
        cx.notify();
    }

    /// Says what came of saving a video where its progress stood, with the way
    /// to the `file` if there is one. A failure stays until it is closed or
    /// another is saved.
    pub(super) fn tell_saved(&mut self, told: Told, file: Option<PathBuf>, cx: &mut Context<Self>) {
        if !self.shown {
            cx.emit(match told.failed {
                true => DeviceEvent::GaveUp(told.says.clone()),
                false => DeviceEvent::Done(told.says.clone()),
            });
            if !told.failed {
                return;
            }
        }
        let lasts = (!told.failed).then_some(SAVED);
        self.post(Row::Saved, told, lasts, cx);
        self.by_hand.saved.file = file;
    }

    /// Goes back to the device as it is now, for what is done to be seen.
    pub(super) fn show_live(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.looking_back() {
            self.go_live(cx);
        }
        if self.inspecting() || self.inspector.soon {
            self.stop_inspecting(window, cx);
        }
    }

    // The app

    /// Why no app can be launched again.
    pub(super) fn relaunch_blocked(&self) -> Option<&'static str> {
        if !self.phase().is_live() {
            return Some("There is no running device here to relaunch an app on.");
        }
        (self.told.launched.is_none()).then_some("No app was launched on this device yet.")
    }

    /// Launches the app that was launched last again, whatever is in front.
    pub(super) fn relaunch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(app) = (self.told.launched.clone()).filter(|_| self.relaunch_blocked().is_none())
        else {
            return;
        };
        if self.by_hand.relaunching.is_some() {
            return;
        }
        self.show_live(window, cx);
        // It takes control, which the keys hand back.
        window.focus(&self.focus, cx);
        let id = self.begin_doing(format!("Relaunching {app}…"), cx);
        self.by_hand.relaunching = Some(id);
        let verb = DeviceVerb::Act {
            input: DeviceInput::Relaunch {},
            expect: None,
            limit_ms: None,
        };
        self.do_by_hand(verb, ACTS, cx, move |this, answer, cx| {
            this.by_hand.relaunching = None;
            this.end_doing(id, cx);
            if let Some(why) = this.why_not(&answer, &format!("{app} couldn't be launched")) {
                this.say_failed(why, cx);
            }
        });
    }

    // Links

    /// Why no link can be opened.
    pub(super) fn link_blocked(&self) -> Option<&'static str> {
        (!self.phase().is_live()).then_some("There is no running device here to open a link on.")
    }

    /// Asks for a link to open, with one to go by.
    pub(super) fn ask_for_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.link_blocked().is_some() {
            return;
        }
        let field = self.by_hand.link.editor.focus_handle(cx);
        let focused = window.focused(cx);
        if focused.as_ref() != Some(&field) {
            self.by_hand.link.from = focused;
        }
        self.show_live(window, cx);
        self.leave_live(cx);
        let copied = chasm_editor::take_clipboard(cx).and_then(|item| item.text());
        let copied = copied.as_deref().and_then(link_in).map(str::to_owned);
        let link = &mut self.by_hand.link;
        link.open = true;
        link.error = None;
        link.opening = None;
        // One that is too long is never stood in for by another.
        let too_long = copied.as_ref().map(String::len);
        let too_long = too_long.filter(|len| *len > DEVICE_LINK_MAX);
        let text = match too_long {
            Some(len) => {
                let says = format!(
                    "The link in the clipboard is too long: it has {len} bytes, and a \
                     device takes at most {DEVICE_LINK_MAX}"
                );
                link.error = Some(says.into());
                String::new()
            }
            None => copied.or_else(|| link.last.clone()).unwrap_or_default(),
        };
        link.editor.update(cx, |editor, cx| {
            editor.set_text(&text, cx);
            editor.focus_and_select_all(window, cx);
        });
        cx.notify();
    }

    pub(super) fn close_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.by_hand.link.open = false;
        self.keep_link_keys(window, cx);
        cx.notify();
    }

    /// Puts the card away, with the keys back where they were as it was asked
    /// for.
    pub(super) fn cancel_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let from = self.by_hand.link.from.take();
        self.close_link(window, cx);
        if let Some(from) = from
            && self.focus.is_focused(window)
        {
            window.focus(&from, cx);
        }
    }

    /// Gives the pane the keys of the link's field once that is gone, and the
    /// field those of the pane while it is there: typing isn't for the device
    /// then.
    pub(super) fn keep_link_keys(&self, window: &mut Window, cx: &mut Context<Self>) {
        let link = &self.by_hand.link;
        if link.open && self.focus.is_focused(window) {
            window.focus(&link.editor.focus_handle(cx), cx);
        }
        if !link.open && link.editor.focus_handle(cx).is_focused(window) {
            window.focus(&self.focus, cx);
        }
    }

    pub(super) fn open_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let link = &mut self.by_hand.link;
        // A copied one may be broken over lines.
        let url: String = link.editor.read(cx).text().split(['\n', '\r']).collect();
        let url = url.trim().to_owned();
        if !link.open || link.opening.is_some() || url.is_empty() {
            return;
        }
        link.error = None;
        // It takes control, which the keys hand back. The pane has them once
        // the field is gone.
        window.focus(&link.editor.focus_handle(cx), cx);
        let id = self.begin_doing("Opening the link…", cx);
        self.by_hand.link.opening = Some(id);
        let verb = DeviceVerb::Act {
            input: DeviceInput::OpenUrl { url: url.clone() },
            expect: None,
            limit_ms: None,
        };
        self.do_by_hand(verb, ACTS, cx, move |this, answer, cx| {
            this.told_link(id, url, &answer, cx)
        });
    }

    fn told_link(&mut self, id: u64, url: String, answer: &Answer, cx: &mut Context<Self>) {
        self.end_doing(id, cx);
        let why = self.why_not(answer, "The link couldn't be opened");
        let link = &mut self.by_hand.link;
        // It may have been closed, and opened for another, meanwhile.
        let asks = link.open && link.opening == Some(id);
        if link.opening == Some(id) {
            link.opening = None;
        }
        // The card has no way to reopen the device, which a row has.
        let older = |why: &SharedString| why.contains(DEVICE_OLDER);
        match why {
            None => {
                link.last = Some(url);
                link.open &= !asks;
            }
            Some(why) if asks && !older(&why) => link.error = Some(why),
            Some(why) => {
                link.open &= !asks;
                self.say_failed(why, cx)
            }
        }
    }

    // Settings

    /// Has chasmd read how the device is set up, which can be changed on it.
    pub(super) fn read_settings(&self, cx: &mut Context<Self>) {
        self.do_by_hand(DeviceVerb::Settings {}, SETS, cx, |_, _, _| {});
    }

    /// Makes `setting`, or says that `what` wasn't done.
    pub(super) fn set_by_hand(
        &mut self,
        setting: DeviceSetting,
        what: &'static str,
        cx: &mut Context<Self>,
    ) {
        self.do_by_hand(to_set(setting), SETS, cx, move |this, answer, cx| {
            if let Some(why) = this.why_not(&answer, what) {
                this.say_failed(why, cx);
            }
        });
    }

    /// Brings the device back to how a new one is, as far as that goes, and
    /// says what isn't.
    pub(super) fn back_to_defaults(&mut self, cx: &mut Context<Self>) {
        let settings = to_defaults(&self.told.settings).into_iter();
        let (names, verbs): (Vec<_>, Vec<_>) = settings
            .map(|(name, setting)| (name, to_set(setting)))
            .unzip();
        self.do_all_by_hand(verbs, SETS, cx, move |this, answers, cx| {
            let failed: Vec<_> = (names.iter().zip(&answers))
                .filter_map(|(name, answer)| {
                    let what = format!("The {name} couldn't be set back");
                    let why = this.why_not(answer, &what)?;
                    Some((name, what, why))
                })
                .collect();
            let says = match &failed[..] {
                [] => return,
                [(_, what, why)] if why.starts_with(what) => why.to_string(),
                [(_, what, why)] => format!("{what}: {why}"),
                all @ [(_, _, why), ..] => {
                    let is_same = all.iter().all(|(_, _, other)| other == why);
                    let why = match is_same {
                        true => format!(": {why}"),
                        false => String::new(),
                    };
                    let names: Vec<_> =
                        all.iter().map(|(name, ..)| format!("the {name}")).collect();
                    let (last, first) = names.split_last().expect("more than one");
                    let names = format!("{} and {last}", first.join(", "));
                    format!(
                        "{} couldn't be set back{why}",
                        crate::fmt::capitalised(&names)
                    )
                }
            };
            this.say_failed(says, cx);
        });
    }

    // Photos

    /// What becomes of photos that are dropped now.
    pub(super) fn takes_photos(&self) -> Takes {
        match self.phase() {
            Phase::Live => Takes::Now,
            Phase::Coming(card) if card.tone != Tone::Closing => Takes::Later,
            Phase::Stale => Takes::Later,
            _ => Takes::No("Open the device to add photos to it"),
        }
    }

    /// Notes the files that are held over the pane, or that none are.
    pub(super) fn drag_files(&mut self, files: Option<&ExternalPaths>, cx: &mut Context<Self>) {
        let over = files.map(|files| Dropped::of(files.paths()));
        if self.by_hand.over != over {
            self.by_hand.over = over;
            cx.notify();
        }
    }

    pub(super) fn drop_files(&mut self, files: &ExternalPaths, cx: &mut Context<Self>) {
        self.by_hand.over = None;
        cx.notify();
        if files.paths().is_empty() {
            return;
        }
        let takes = self.takes_photos();
        if let Takes::No(why) = takes {
            let told = Told {
                says: why.into(),
                shorter: Vec::new(),
                failed: true,
            };
            return self.post(Row::Refused, told, Some(BAD), cx);
        }
        self.by_hand.refused = Notice::default();
        let mut dropped = Dropped::of(files.paths());
        if takes == Takes::Later {
            let others = std::mem::take(&mut dropped.others);
            if !others.is_empty() {
                let none = Dropped {
                    others,
                    ..Dropped::default()
                };
                self.tell_photos(outcome(&none, &[], &[], None, false), false, cx);
            }
            return self.keep_waiting(dropped, cx);
        }
        if dropped.is_empty() {
            let told = outcome(&dropped, &[], &[], None, false);
            return self.tell_photos(told, false, cx);
        }
        let runtime_dir = self.paths.runtime_dir.clone();
        let files = [&dropped.photos[..], &dropped.videos[..]].concat();
        self.add_photos(dropped, cx, move || {
            let dir = tempfile::Builder::new()
                .prefix(COPIES)
                .tempdir_in(&runtime_dir)
                .map_err(|e| format!("no room for the copies: {e}"))?;
            let (files, unread) = copies(&files, dir.path());
            let keep: Box<dyn FnOnce(bool)> = Box::new(move |read_still| {
                if read_still {
                    let _ = dir.keep();
                }
            });
            Ok((files, unread, keep))
        });
    }

    /// Has the files of `dropped` wait for the device to be ready, each once.
    fn keep_waiting(&mut self, dropped: Dropped, cx: &mut Context<Self>) {
        let mut files = Vec::new();
        for file in [dropped.photos, dropped.videos].concat() {
            if !self.by_hand.waiting.contains(&file) {
                self.by_hand.waiting.push(file.clone());
                self.by_hand.saving.push(file.clone());
                files.push(file);
            }
        }
        if files.is_empty() {
            return;
        }
        let (data_dir, worktree) = (self.paths.data_dir.clone(), self.worktree.clone());
        let saved = cx.background_spawn({
            let files = files.clone();
            async move { Batch::save(&data_dir, worktree, &files) }
        });
        cx.spawn(async move |this, cx| {
            let unread = saved.await;
            let _ = this.update(cx, |this, cx| {
                this.by_hand.saving.retain(|file| !files.contains(file));
                this.read_waiting(cx);
                if let Some(said) = of_each(&unread, "couldn't be read", "couldn't be read") {
                    let told = Told {
                        says: said.into(),
                        shorter: Vec::new(),
                        failed: true,
                    };
                    this.tell_photos(told, false, cx);
                }
                cx.emit(DeviceEvent::Waits);
            });
        })
        .detach();
    }

    /// Takes up what waits, by what is kept of it.
    pub(super) fn read_waiting(&mut self, cx: &mut Context<Self>) {
        let kept = super::waiting::of(&self.paths.data_dir, &self.worktree);
        let kept = kept.into_iter().flat_map(|batch| batch.files);
        let mut waiting = self.by_hand.saving.clone();
        waiting.extend(kept.map(|(from, _)| from));
        self.by_hand.waiting = waiting;
        cx.notify();
    }

    /// What the pane says while photos wait.
    pub(super) fn waiting_says(&self) -> Option<Told> {
        let waiting = Dropped::of(&self.by_hand.waiting);
        if waiting.is_empty() {
            return None;
        }
        let what = waiting.what();
        let says = SharedString::from(format!("{what} will be added when the device is ready"));
        Some(Told {
            says: says.clone(),
            shorter: vec![
                says,
                format!("{what} will be added when ready").into(),
                format!("{what} when ready").into(),
            ],
            failed: false,
        })
    }

    /// Takes `batches` from among those that wait, those that no one else
    /// has, and tells what they hold.
    fn claim(&mut self, mut batches: Vec<Batch>, cx: &mut Context<Self>) -> (Vec<Batch>, Dropped) {
        batches.retain(Batch::claim);
        self.read_waiting(cx);
        let mut seen = Vec::new();
        for (from, _) in batches.iter().flat_map(|batch| &batch.files) {
            if !seen.contains(from) {
                seen.push(from.clone());
            }
        }
        (batches, Dropped::of(&seen))
    }

    /// Adds what waited for the device.
    pub(super) fn add_waiting(&mut self, batches: Vec<Batch>, cx: &mut Context<Self>) {
        let (batches, dropped) = self.claim(batches, cx);
        if dropped.is_empty() {
            return;
        }
        self.add_photos(dropped, cx, move || {
            let mut seen = Vec::new();
            let mut files = Vec::new();
            let mut videos = Vec::new();
            for (from, copy) in batches.iter().flat_map(|batch| &batch.files) {
                if !seen.contains(&from) {
                    seen.push(from);
                    let copy = copy.to_string_lossy().into_owned();
                    match DeviceMedia::of(&copy) {
                        Some(DeviceMedia::Video) => videos.push(copy),
                        _ => files.push(copy),
                    }
                }
            }
            files.append(&mut videos);
            let keep: Box<dyn FnOnce(bool)> = Box::new(move |read_still| {
                if !read_still {
                    batches.iter().for_each(Batch::remove);
                }
            });
            Ok((files, Vec::new(), keep))
        });
    }

    /// Says that what waited for the device isn't added.
    pub(super) fn give_up_waiting(
        &mut self,
        batches: Vec<Batch>,
        why: Why,
        cx: &mut Context<Self>,
    ) {
        let (batches, dropped) = self.claim(batches, cx);
        batches.iter().for_each(Batch::remove);
        if dropped.is_empty() {
            return;
        }
        let not = match dropped.photos.len() + dropped.videos.len() {
            1 => "wasn't added",
            _ => "weren't added",
        };
        let because = match why {
            Why::Closed => "the device closed",
            Why::NotStarted => "the device didn't start",
        };
        let what = dropped.what();
        let says = SharedString::from(format!("{what} {not}: {because}"));
        let told = Told {
            says: says.clone(),
            shorter: vec![says, format!("{what} {not}").into()],
            failed: true,
        };
        self.tell_photos(told, true, cx);
    }

    /// Has chasmd add the files that `prepare` makes ready for it, and says
    /// what came of `dropped`.
    fn add_photos(
        &mut self,
        dropped: Dropped,
        cx: &mut Context<Self>,
        prepare: impl FnOnce() -> Result<Prepared, String> + Send + 'static,
    ) {
        let id = self.begin_doing(format!("Adding {} to Photos…", dropped.what()), cx);
        // Those before it, and one of an agent's, may have to end first.
        self.by_hand.adding += 1;
        let patience = ADDS * (self.by_hand.adding + 1);
        let (paths, worktree) = (self.paths.clone(), self.worktree.clone());
        let added = cx.background_spawn(async move {
            let (files, unread, done) = match prepare() {
                Ok(prepared) => prepared,
                Err(why) => return (Some(Err(NoAnswer::Refused(why))), Vec::new()),
            };
            let answer = (!files.is_empty()).then(|| {
                let verb = to_set(DeviceSetting::AddPhotos { files });
                ask(&paths, worktree, true, verb, patience)
            });
            // What chasmd began goes on, and reads them. They are removed
            // later ([`remove_old_copies`]).
            done(matches!(answer, Some(Err(NoAnswer::Lost(_)))));
            (answer, unread)
        });
        cx.spawn(async move |this, cx| {
            let added = added.await;
            let _ = this.update(cx, |this, cx| {
                this.by_hand.adding -= 1;
                this.end_doing(id, cx);
                let (told, closed) = this.told_photos(dropped, added);
                this.tell_photos(told, closed, cx);
            });
        })
        .detach();
    }

    /// Says what came of dropped files in the line under the device, or in a
    /// row of the pane where that isn't there: it looks back, inspects, or
    /// the device `closed`, as which it stays until it is read.
    fn tell_photos(&mut self, told: Told, closed: bool, cx: &mut Context<Self>) {
        cx.notify();
        if told.says.contains(DEVICE_OLDER) && self.shown && self.phase().is_live() {
            return self.offer_reopen(cx);
        }
        if !closed && self.tells_by_hand() {
            return self.say_by_hand(told, cx);
        }
        if !self.shown {
            cx.emit(match told.failed {
                true => DeviceEvent::GaveUp(told.says.clone()),
                false => DeviceEvent::Done(told.says.clone()),
            });
            if !told.failed {
                return;
            }
        }
        let lasts = match (told.failed, closed) {
            (true, true) => None,
            (true, false) => Some(BAD),
            (false, _) => Some(GOOD),
        };
        self.post(Row::Refused, told, lasts, cx);
    }

    /// What came of `dropped`, by chasmd's answer if it was asked and the
    /// names of those that couldn't be read, and whether the device closed.
    fn told_photos(
        &self,
        mut dropped: Dropped,
        (answer, unread): (Option<Answer>, Vec<String>),
    ) -> (Told, bool) {
        for unread in &unread {
            let files = [&mut dropped.photos, &mut dropped.videos];
            for files in files {
                if let Some(at) = files.iter().position(|file| name(file) == *unread) {
                    files.remove(at);
                    break;
                }
            }
        }
        let what = format!("{} couldn't be added to Photos", dropped.what());
        let closed = matches!(&answer, Some(Ok(report))
            if report.outcome == DeviceOutcome::NoDevice
                && (!self.phase().is_live() || report.message.contains("closed")));
        if (answer.as_ref()).is_some_and(may_be_added) {
            let may_be = Some(dropped.may_be_in().into());
            let none = Dropped::default();
            let others = std::mem::take(&mut dropped.others);
            let mut told = outcome(&Dropped { others, ..none }, &[], &unread, may_be, false);
            (told.shorter).push("Look in Photos before adding again".into());
            return (told, !self.phase().is_live());
        }
        let why = match closed {
            true => Some(format!("{what}: the device closed").into()),
            false => (answer.as_ref()).and_then(|answer| self.why_not(answer, &what)),
        };
        let mut left = match answer {
            Some(Ok(report)) => report.left_out,
            _ => Vec::new(),
        };
        if why.is_some() && left.is_empty() {
            let files = dropped.photos.iter().chain(&dropped.videos);
            left = files.map(|file| name(file)).collect();
        }
        (outcome(&dropped, &left, &unread, why, closed), closed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_is_told_from_what_looks_like_one() {
        for link in [
            "https://example.com/a?b=c",
            " quay://boat/cedar\n",
            "com.example.app://x",
            "exp+app://expo-development-client/?url=http%3A%2F%2F10.0.0.1",
            "mailto:me@example.com",
            "tel:123",
        ] {
            assert_eq!(link_in(link), Some(link.trim()));
        }
        for text in [
            "",
            "localhost:3000",
            "see https://example.com",
            "https://a.example\nhttps://b.example",
            "file:///etc/hosts",
            "javascript:alert(1)",
            "note: call",
            "//example.com",
            "app://",
        ] {
            assert_eq!(link_in(text), None, "{text}");
        }
    }

    fn dropped(names: &[&str]) -> Dropped {
        let paths: Vec<_> = names.iter().map(|n| Path::new("/a").join(n)).collect();
        Dropped::of(&paths)
    }

    #[test]
    fn what_did_not_come_in_is_named() {
        let told = |names: &[&str], left: &[&str]| {
            let left: Vec<_> = left.iter().map(|l| (*l).to_owned()).collect();
            let told = outcome(&dropped(names), &left, &[], None, false);
            (told.says.to_string(), told.failed)
        };
        let added = "Added 2 photos to Photos".to_owned();
        assert_eq!(told(&["a.png", "b.JPG"], &[]), (added, false));
        let (mixed, failed) = told(&["a.png", "notes.txt"], &[]);
        assert!(mixed.contains("Added 1 photo ") && mixed.contains("notes.txt isn't"));
        assert!(!failed);
        let (half, failed) = told(&["a.png", "b.mov"], &["b.mov"]);
        assert!(half.contains("Added 1 photo to") && half.contains("b.mov couldn't"));
        assert!(failed);
        // Of two of one name, one came.
        let (twins, _) = told(&["x/a.png", "y/a.png"], &["a.png"]);
        assert!(twins.contains("Added 1 photo to"), "{twins}");
        let (twins, _) = told(&["x/a.png", "y/a.png"], &["a.png", "a.png"]);
        assert!(!twins.contains("Added"), "{twins}");
        let (none, failed) = told(&["a.txt", "b.txt"], &[]);
        assert!(
            none.starts_with("a.txt and b.txt aren't") && failed,
            "{none}"
        );
    }

    #[test]
    fn dropped_files_are_copied_by_their_names() {
        let dir = tempfile::tempdir().unwrap();
        let (one, two) = (dir.path().join("one"), dir.path().join("two"));
        for at in [&one, &two] {
            std::fs::create_dir(at).unwrap();
            std::fs::write(at.join("a.png"), at.to_str().unwrap()).unwrap();
        }
        let to = dir.path().join("to");
        std::fs::create_dir(&to).unwrap();
        // A folder may be called anything.
        std::fs::create_dir(one.join("trip.jpg")).unwrap();
        let files = [one.join("a.png"), two.join("a.png"), one.join("trip.jpg")];
        let (copied, left) = copies(&files, &to);
        assert_eq!(left, ["trip.jpg"]);
        let read: Vec<_> = copied
            .iter()
            .map(|f| std::fs::read_to_string(f).unwrap())
            .collect();
        assert_eq!(read, [one.to_str().unwrap(), two.to_str().unwrap()]);
        assert!(copied.iter().all(|f| f.ends_with("/a.png")));
    }

    #[test]
    fn only_what_differs_goes_back_to_the_defaults() {
        let mut now = DeviceSettings {
            appearance: Some(DeviceAppearance::Light),
            text_size: Some(DEVICE_TEXT_SIZE.into()),
            location: None,
        };
        assert_eq!(to_defaults(&now), []);
        assert_eq!(to_defaults(&DeviceSettings::default()), []);
        now.location = "1,2".parse().ok();
        now.appearance = Some(DeviceAppearance::Dark);
        let light = DeviceAppearance::Light;
        assert_eq!(
            to_defaults(&now),
            [
                ("appearance", DeviceSetting::Appearance { to: light }),
                ("location", DeviceSetting::Location { to: None }),
            ]
        );
    }

    #[test]
    fn only_old_copies_of_dropped_files_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let make = |name: &str, age: Duration| {
            let at = dir.path().join(name);
            std::fs::create_dir(&at).unwrap();
            std::fs::write(at.join("a.png"), "").unwrap();
            let changed = std::time::SystemTime::now() - age;
            let folder = std::fs::File::open(&at).unwrap();
            folder.set_modified(changed).unwrap();
            at
        };
        let old = make("dropped-old", OLD * 2);
        let new = make("dropped-new", Duration::ZERO);
        let other = make("other", OLD * 2);
        remove_old_copies(dir.path(), dir.path());
        assert_eq!([old, new, other].map(|at| at.exists()), [false, true, true]);
    }
}
