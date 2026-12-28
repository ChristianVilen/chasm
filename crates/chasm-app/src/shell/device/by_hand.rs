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
    DEVICE_LINK_MAX, DEVICE_TEXT_SIZE, DeviceAppearance, DeviceInput, DeviceMedia, DeviceOutcome,
    DeviceReport, DeviceSetting, DeviceSettings, DeviceVerb,
};
use gpui::{
    AppContext as _, Context, Entity, ExternalPaths, Focusable as _, SharedString, Task, Window,
};

use super::inspect::ask;
use super::phase::Phase;
use super::{DeviceEvent, DevicePane};
use crate::style;

/// How long a link or a launch may take, with an agent's action to end first.
const ACTS: Duration = Duration::from_secs(90);
/// How long a setting may take.
const SETS: Duration = Duration::from_secs(30);
/// How long one lot of photos and videos may take, which is longer than
/// chasmd waits for it.
const ADDS: Duration = Duration::from_secs(330);
/// How long it is told what was done, and what couldn't be.
const GOOD: Duration = Duration::from_secs(5);
const BAD: Duration = Duration::from_secs(10);

/// How something went, or that it goes on.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Told {
    pub says: SharedString,
    pub failed: bool,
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
    /// The files that are held over the pane, by what they are.
    pub over: Option<Dropped>,
}

impl ByHand {
    pub fn new(cx: &mut Context<DevicePane>) -> Self {
        let looks = |_: &gpui::App| chasm_editor::EditorStyle {
            font: gpui::font(chasm_editor::platform::mono()),
            ..chasm_ui::theme::Palette::current().inline_editor_style(style::ty::LABEL)
        };
        let editor = cx.new(|cx| chasm_ui::theme::editor("", looks, cx));
        Self {
            link: Link {
                editor,
                open: false,
                error: None,
                opening: None,
                last: None,
            },
            doing: Vec::new(),
            relaunching: None,
            adding: 0,
            told: None,
            clears: None,
            next: 1,
            over: None,
        }
    }

    /// What there is to say of it now.
    pub fn says(&self) -> Option<Told> {
        self.told.clone().or_else(|| {
            let (_, says) = self.doing.last()?;
            Some(Told {
                says: says.clone(),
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

fn name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

/// Says something of `names`: by name of one, else by how many they are.
fn of_each(names: &[String], one: &str, many: &str) -> Option<String> {
    match names {
        [] => None,
        [name] => Some(format!("{name} {one}")),
        names => Some(format!("{} files {many}", names.len())),
    }
}

/// What came of `dropped`, of which those named in `left` weren't added, and
/// `why` if that is known.
fn outcome(dropped: &Dropped, left: &[String], why: Option<SharedString>) -> Told {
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
    let failed = added.is_none() || !left.is_empty();
    let why = why.filter(|_| added.is_none()).map(|why| why.to_string());
    let left = why.or_else(|| of_each(left, "couldn't be added", "couldn't be added"));
    let others = of_each(
        &dropped.others,
        "isn't a photo or a video",
        "aren't photos or videos",
    );
    let all: Vec<_> = [added, left, others].into_iter().flatten().collect();
    Told {
        says: all.join(". ").into(),
        failed,
    }
}

/// Copies `files` into `dir`, each by its name. chasmd may not be allowed to
/// read where they are, as the Desktop, while the user gave them to the app.
/// Returns the copies, and the names of those that couldn't be read.
fn copies(files: &[PathBuf], dir: &Path) -> (Vec<String>, Vec<String>) {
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

/// `text` if it is a link and nothing else: one with a scheme that an app may
/// open. What only looks like one, as `localhost:3000`, isn't.
fn link_in(text: &str) -> Option<&str> {
    let text = text.trim();
    if text.len() > DEVICE_LINK_MAX || text.contains(|c: char| c.is_whitespace() || c.is_control())
    {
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

/// The settings that bring a device back to how a new one is.
pub(super) fn to_defaults(now: &DeviceSettings) -> Vec<DeviceSetting> {
    let light = DeviceAppearance::Light;
    let dark = now.appearance.is_some_and(|is| is != light);
    let sized = (now.text_size.as_ref()).is_some_and(|size| size != DEVICE_TEXT_SIZE);
    let to = DEVICE_TEXT_SIZE.to_owned();
    [
        dark.then_some(DeviceSetting::Appearance { to: light }),
        sized.then_some(DeviceSetting::TextSize { to }),
        (now.location.is_some()).then_some(DeviceSetting::Location { to: None }),
    ]
    .into_iter()
    .flatten()
    .collect()
}

type Answer = Result<Box<DeviceReport>, String>;

impl DevicePane {
    /// Has chasmd do each of `verbs` as the user's own doing, and goes on
    /// with the answer to the first that failed or the last.
    fn do_by_hand(
        &self,
        verbs: Vec<DeviceVerb>,
        patience: Duration,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Answer, &mut Context<Self>) + 'static,
    ) {
        let (paths, worktree) = (self.paths.clone(), self.worktree.clone());
        let answer = cx.background_spawn(async move {
            let mut last = Err("nothing was asked".to_owned());
            for verb in verbs {
                last = ask(&paths, worktree.clone(), true, verb, patience);
                if !last
                    .as_ref()
                    .is_ok_and(|r| r.outcome == DeviceOutcome::Done)
                {
                    break;
                }
            }
            last
        });
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |this, cx| then(this, answer, cx));
        })
        .detach();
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

    fn say_failed(&mut self, says: impl Into<SharedString>, cx: &mut Context<Self>) {
        let says = says.into();
        self.say_by_hand(Told { says, failed: true }, cx);
    }

    /// Goes back to the device as it is now, for what is done to be seen.
    fn show_live(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
        let id = self.begin_doing(format!("Relaunching {app}…"), cx);
        self.by_hand.relaunching = Some(id);
        let verb = DeviceVerb::Act {
            input: DeviceInput::Relaunch {},
            expect: None,
            limit_ms: None,
        };
        self.do_by_hand(vec![verb], ACTS, cx, move |this, answer, cx| {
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
        self.show_live(window, cx);
        self.leave_live(cx);
        let copied = chasm_editor::take_clipboard(cx).and_then(|item| item.text());
        let copied = copied.as_deref().and_then(link_in).map(str::to_owned);
        let link = &mut self.by_hand.link;
        link.open = true;
        link.error = None;
        link.opening = None;
        let text = copied.or_else(|| link.last.clone()).unwrap_or_default();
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

    /// Gives the pane the keys of the link's field once that is gone.
    pub(super) fn keep_link_keys(&self, window: &mut Window, cx: &mut Context<Self>) {
        let link = &self.by_hand.link;
        if !link.open && link.editor.focus_handle(cx).is_focused(window) {
            window.focus(&self.focus, cx);
        }
    }

    pub(super) fn open_link(&mut self, cx: &mut Context<Self>) {
        let link = &mut self.by_hand.link;
        // A copied one may be broken over lines.
        let url: String = link.editor.read(cx).text().split(['\n', '\r']).collect();
        let url = url.trim().to_owned();
        if !link.open || link.opening.is_some() || url.is_empty() {
            return;
        }
        link.error = None;
        let id = self.begin_doing("Opening the link…", cx);
        self.by_hand.link.opening = Some(id);
        let verb = DeviceVerb::Act {
            input: DeviceInput::OpenUrl { url: url.clone() },
            expect: None,
            limit_ms: None,
        };
        self.do_by_hand(vec![verb], ACTS, cx, move |this, answer, cx| {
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
        match why {
            None => {
                link.last = Some(url);
                link.open &= !asks;
            }
            Some(why) if asks => link.error = Some(why),
            Some(why) => self.say_failed(why, cx),
        }
    }

    // Settings

    /// Has chasmd read how the device is set up, which can be changed on it.
    pub(super) fn read_settings(&self, cx: &mut Context<Self>) {
        self.do_by_hand(vec![DeviceVerb::Settings {}], SETS, cx, |_, _, _| {});
    }

    /// Makes `settings`, or says that `what` wasn't done.
    pub(super) fn set_by_hand(
        &mut self,
        settings: Vec<DeviceSetting>,
        what: &'static str,
        cx: &mut Context<Self>,
    ) {
        if settings.is_empty() {
            return;
        }
        let set = |setting| DeviceVerb::Set {
            setting,
            expect: None,
            limit_ms: None,
        };
        let verbs = settings.into_iter().map(set).collect();
        self.do_by_hand(verbs, SETS, cx, move |this, answer, cx| {
            if let Some(why) = this.why_not(&answer, what) {
                this.say_failed(why, cx);
            }
        });
    }

    // Photos

    /// Why no photos can be added now.
    pub(super) fn photos_blocked(&self) -> Option<&'static str> {
        if matches!(self.phase(), Phase::Coming(_) | Phase::Stale) {
            Some("Photos can be added once the device is ready")
        } else if !self.phase().is_live() {
            Some("Open the device to add photos to it")
        } else if self.looking_back() {
            Some("Go back to live to add photos")
        } else if self.inspecting() || self.inspector.soon {
            Some("Stop inspecting to add photos")
        } else {
            None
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
        if let Some(why) = self.photos_blocked() {
            return self.fail(why, cx);
        }
        let dropped = Dropped::of(files.paths());
        if dropped.is_empty() {
            return self.say_by_hand(outcome(&dropped, &[], None), cx);
        }
        let id = self.begin_doing(format!("Adding {} to Photos…", dropped.what()), cx);
        // Those before it, and one of an agent's, may have to end first.
        self.by_hand.adding += 1;
        let patience = ADDS * (self.by_hand.adding + 1);
        let (paths, worktree) = (self.paths.clone(), self.worktree.clone());
        let files = [&dropped.photos[..], &dropped.videos[..]].concat();
        let added = cx.background_spawn(async move {
            let dir = tempfile::Builder::new()
                .prefix("dropped-")
                .tempdir_in(&paths.runtime_dir)
                .map_err(|e| format!("no room for the copies: {e}"))?;
            let (files, unread) = copies(&files, dir.path());
            if files.is_empty() {
                return Ok((None, unread));
            }
            let verb = DeviceVerb::Set {
                setting: DeviceSetting::AddPhotos { files },
                expect: None,
                limit_ms: None,
            };
            let report = ask(&paths, worktree, true, verb, patience)?;
            Ok((Some(report), unread))
        });
        cx.spawn(async move |this, cx| {
            let added = added.await;
            let _ = this.update(cx, |this, cx| {
                this.by_hand.adding -= 1;
                this.end_doing(id, cx);
                let told = this.told_photos(&dropped, added);
                this.say_by_hand(told, cx);
            });
        })
        .detach();
    }

    fn told_photos(
        &self,
        dropped: &Dropped,
        added: Result<(Option<Box<DeviceReport>>, Vec<String>), String>,
    ) -> Told {
        let what = format!("{} couldn't be added to Photos", dropped.what());
        let (report, mut left) = match added {
            Ok((Some(report), left)) => (Ok(report), left),
            Ok((None, left)) => return outcome(dropped, &left, None),
            Err(why) => (Err(why), Vec::new()),
        };
        let named = report.as_ref().map_or(&[][..], |r| &r.left_out);
        match self.why_not(&report, &what) {
            Some(says) if named.is_empty() => Told { says, failed: true },
            why => {
                left.extend(named.iter().cloned());
                outcome(dropped, &left, why)
            }
        }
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
        let long = format!("app://{}", "x".repeat(DEVICE_LINK_MAX));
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
            &long,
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
            let told = outcome(&dropped(names), &left, None);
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
        assert!(none.starts_with("2 files aren't") && failed, "{none}");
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
                DeviceSetting::Appearance { to: light },
                DeviceSetting::Location { to: None },
            ]
        );
    }
}
