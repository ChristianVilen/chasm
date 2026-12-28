//! Setting a device up: how it looks, what an app may do, where it says it
//! is and what photos it has.
//!
//! These outlive whoever set them, so what isn't as usual is told with each
//! look and launch. They are done by the system's word and never by what
//! the screen shows: "done" is only said of what was read back or counted,
//! or can't be told otherwise. So none has the checks an action has
//! ([`Driver::act`]), such as for a crash, and iOS may end an app over a
//! permission.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, TryLockError};
use std::thread;
use std::time::{Duration, Instant};

use chasm_device_protocol::{Action, Appearance, Doing, Permission};
use chasm_protocol::{
    DEVICE_SERVICES, DEVICE_TEXT_SIZES, DeviceAppearance, DeviceExpect, DeviceExpected,
    DeviceLocation, DeviceMedia, DeviceOutcome, DevicePermission, DeviceReport, DeviceSetting,
    DeviceSettings,
};

use super::super::core::{Core, Live, Stage, lock};
use super::super::runs::Run;
use super::super::screen::Moves;
use super::super::sim::{Power, Sim, SimError, Watch};
use super::super::{check_bundle, store};
use super::by_hand::in_words;
use super::{
    Driver, ERROR_TEXT, Early, LOOK, STEP_TEXT, first_sentence, not_done, plain, quoted, report,
    shown_expectation, undone, verdict,
};
use chasm_device_protocol::Actor;

/// How long an app may take to quit, and added photos to be in the library.
const QUITS: Duration = Duration::from_secs(5);
const ARRIVES: Duration = Duration::from_secs(15);
/// The same after an error, which some may have come in before.
const ARRIVES_LATE: Duration = Duration::from_secs(2);
/// How long a look waits for what is being changed.
const READS: Duration = Duration::from_secs(5);
const REOPEN: &str = "Open it again with `chasm device open`, and add those that are missing";
const REOPEN_TO_LOOK: &str = "Open it again with `chasm device open`, and see in the app's photo \
                              picker whether they are there";
const POLL: Duration = Duration::from_millis(50);

/// Who changes a device's settings now. Apart from the turn at acting, so
/// that the user's change doesn't wait for what an agent does.
#[derive(Default)]
pub(in super::super) struct Changing {
    /// Held while they are changed or read.
    turn: Mutex<()>,
    /// Held while photos are added, which can take long.
    adding: Mutex<()>,
    /// Held while the device takes them. A close waits for it.
    putting: Mutex<()>,
    /// The library didn't get ready for photos in the time it has.
    never_ready: AtomicBool,
    /// A close stopped waiting, so the device is shut down meanwhile.
    pub(super) cut: AtomicBool,
    by_user: Mutex<ByUser>,
}

impl Changing {
    pub(super) fn is_putting(&self) -> bool {
        matches!(self.putting.try_lock(), Err(TryLockError::WouldBlock))
    }
}

/// Which of them are as the user set them, and not an agent or somebody at
/// the device.
#[derive(Clone, Copy, Default)]
struct ByUser {
    appearance: bool,
    text_size: bool,
    location: bool,
}

fn adds_photos(setting: &DeviceSetting) -> bool {
    matches!(setting, DeviceSetting::AddPhotos { .. })
}

/// Whether iOS ends a running app as this changes for it.
fn ends_apps(service: &str) -> bool {
    !matches!(service, "location" | "location-always" | "siri")
}

/// What an app has to say in its `Info.plist` to use a service: one of
/// these.
fn usage_keys(service: &str) -> &'static [&'static str] {
    match service {
        "camera" => &["NSCameraUsageDescription"],
        "microphone" => &["NSMicrophoneUsageDescription"],
        "photos" => &["NSPhotoLibraryUsageDescription"],
        "photos-add" => &["NSPhotoLibraryAddUsageDescription"],
        "contacts" => &["NSContactsUsageDescription"],
        "calendar" => &[
            "NSCalendarsFullAccessUsageDescription",
            "NSCalendarsUsageDescription",
        ],
        "reminders" => &[
            "NSRemindersFullAccessUsageDescription",
            "NSRemindersUsageDescription",
        ],
        "location" => &["NSLocationWhenInUseUsageDescription"],
        "location-always" => &["NSLocationAlwaysAndWhenInUseUsageDescription"],
        "media-library" => &["NSAppleMusicUsageDescription"],
        "motion" => &["NSMotionUsageDescription"],
        "siri" => &["NSSiriUsageDescription"],
        _ => &[],
    }
}

impl Core {
    /// Where the bundle of an app is, also of one of the system's.
    pub(super) fn app_at(&self, udid: &str, bundle: &str) -> Result<Option<PathBuf>, SimError> {
        match self.sims.app(udid, bundle) {
            None if of_system(bundle) => self.sims.system_app(udid, bundle),
            app => Ok(app),
        }
    }

    /// The ID of the running device whose simulator is `udid`.
    pub(super) fn device_of(&self, udid: &str) -> Option<String> {
        let st = self.state();
        let is = |l: &super::super::core::Live| l.udid.as_deref() == Some(udid);
        (st.live.iter().find(|(_, l)| is(l))).map(|(id, _)| id.clone())
    }

    /// Whether the device whose simulator is `udid` is off or about to be.
    fn is_closing(&self, udid: &str) -> bool {
        let st = self.state();
        let is = |l: &Live| l.udid.as_deref() == Some(udid) && matches!(l.stage, Stage::Ready);
        !st.live.values().any(is)
    }

    /// How a device is set up, as last read.
    fn settings_of(&self, udid: &str) -> DeviceSettings {
        let Some(id) = self.device_of(udid) else {
            return DeviceSettings::default();
        };
        let device = store::device(&self.db(), &id).ok().flatten();
        let known = self.state().live.get(&id).map(|l| l.settings.clone());
        DeviceSettings {
            location: device.and_then(|d| d.location),
            ..known.unwrap_or_default()
        }
    }

    /// Reads how a device is set up, which can be changed on it too. What
    /// can't be read now is as it was last known.
    pub(in super::super) fn read_settings(&self, run: &Run, udid: &str) -> DeviceSettings {
        let changing = &run.shown.settings;
        let end = Instant::now() + READS;
        let _turn = loop {
            match changing.turn.try_lock() {
                Ok(turn) => break turn,
                Err(_) if Instant::now() < end => thread::sleep(POLL),
                Err(_) => return self.settings_of(udid),
            }
        };
        let (appearance, size) = thread::scope(|scope| {
            let appearance = scope.spawn(|| self.sims.appearance(udid).ok());
            let size = self.sims.text_size(udid).ok();
            (appearance.join().unwrap_or_default(), size)
        });
        let before = self.settings_of(udid);
        {
            let mut by_user = lock(&changing.by_user);
            by_user.appearance &= appearance.is_none() || appearance == before.appearance;
            by_user.text_size &= size.is_none() || size == before.text_size;
        }
        self.note_settings(udid, |set| {
            set.appearance = appearance.or(set.appearance);
            set.text_size = size.or(set.text_size.take());
        });
        self.settings_of(udid)
    }

    fn note_settings(&self, udid: &str, note: impl FnOnce(&mut DeviceSettings)) {
        if let Some(id) = self.device_of(udid) {
            self.with_live(&id, |l| note(&mut l.settings));
            self.changed();
        }
    }

    /// Has the device say it is at `to`. The record comes first, so that no
    /// device is at a place that nobody knows of.
    fn set_location(&self, udid: &str, to: Option<DeviceLocation>) -> Result<(), SimError> {
        let internal = |e: rusqlite::Error| SimError::Failed(e.to_string());
        let id = self.device_of(udid).ok_or(SimError::Stopped)?;
        let was = store::device(&self.db(), &id).map_err(internal)?;
        let note = |place| store::set_location(&self.db(), &id, place).map_err(internal);
        if to.is_some() {
            note(to)?;
        }
        let set = self.sims.set_location(udid, to);
        match (&set, to) {
            (Err(SimError::TimedOut(_)), _) | (Ok(()), Some(_)) => {}
            (Ok(()), None) => note(None)?,
            (Err(_), _) => note(was.and_then(|d| d.location))?,
        }
        self.changed();
        set
    }
}

impl Driver<'_> {
    /// Does `work`, and tells with it how the device is set up, which is
    /// read meanwhile.
    pub(super) fn with_settings(&self, work: impl FnOnce() -> DeviceReport) -> DeviceReport {
        let (core, run, udid) = (self.core, self.run, self.udid);
        let mut answer = thread::scope(|scope| {
            scope.spawn(move || core.read_settings(run, udid));
            work()
        });
        // They may have been changed during the work.
        answer.settings = Some(core.settings_of(udid));
        answer
    }

    /// Tells an agent what others changed of the settings since its last
    /// command.
    pub(super) fn tell_change(&self, answer: &mut DeviceReport) {
        if *self.actor == Actor::User {
            return;
        }
        if self.core.device_of(self.udid).is_none() {
            // It is off, and how it is set up isn't known.
            return;
        }
        let now = self.core.settings_of(self.udid);
        let Some(before) = self.seen(|seen| seen.settings.replace(now.clone())) else {
            return;
        };
        let by_user = *lock(&self.run.shown.settings.by_user);
        let (users, others) = changed(&before, &now, by_user);
        let mut told = answer.message.clone();
        if !users.is_empty() {
            let what = users.join(" and ");
            told += &format!(" The user set {what} since your last command.");
        }
        if !others.is_empty() {
            let what = others.join(" and ");
            told += &format!(" Changed since your last command: {what}.");
        }
        answer.message = told.trim().to_owned();
    }

    /// Notes what this command itself changed, so that it isn't told as
    /// another's doing.
    fn changes(
        &self,
        note: impl Fn(&mut DeviceSettings),
        which: impl Fn(&mut ByUser) -> &mut bool,
    ) {
        *which(&mut lock(&self.run.shown.settings.by_user)) = *self.actor == Actor::User;
        self.seen(|seen| seen.settings.iter_mut().for_each(note));
    }

    pub(super) fn set(
        &self,
        setting: &DeviceSetting,
        expect: Option<&DeviceExpect>,
        limit_ms: u32,
    ) -> DeviceReport {
        // An agent's commands take turns; the user's waits for none of them.
        // Photos can take minutes, and have a turn of their own.
        let takes_turn = *self.actor != Actor::User && !adds_photos(setting);
        let _turn = takes_turn.then(|| lock(&self.run.shown.acting));
        // The pane tells of a crash by itself.
        let earlier = (!self.by_hand).then(|| self.crash()).flatten();
        let had = self.run.state().and_then(|s| s.control);
        let leave = self.not_gone().and_then(|()| self.permit());
        let done = leave.and_then(|permit| {
            self.as_step(&permit, self.doing_of(setting), || {
                let done = self.set_now(setting, expect, limit_ms);
                let done = done.unwrap_or_else(|early| *early);
                if done.outcome == DeviceOutcome::Unsure {
                    // There may be no action whose result tells.
                    let why = || first_sentence(&done.message);
                    lock(&self.why).get_or_insert_with(why);
                }
                Ok(done)
            })
        });
        let mut done = done.unwrap_or_else(|early| *early);
        self.tell_crash(&mut done, earlier);
        if expect.is_some() && *self.actor == Actor::User && had != Some(Actor::User) {
            // Waiting took it, and the command isn't the user at the device.
            self.run.release(&Actor::User);
        }
        done
    }

    /// What `setting` does, in the words for people.
    fn doing_of(&self, setting: &DeviceSetting) -> Doing {
        match setting {
            DeviceSetting::Appearance { to } => Doing::Appearance {
                to: match to {
                    DeviceAppearance::Light => Appearance::Light,
                    DeviceAppearance::Dark => Appearance::Dark,
                },
            },
            DeviceSetting::TextSize { to } => Doing::TextSize {
                to: plain(to, STEP_TEXT),
            },
            DeviceSetting::Permission {
                service,
                bundle,
                to,
            } => Doing::Permission {
                service: plain(service, STEP_TEXT),
                app: self.app_name(bundle),
                to: match to {
                    DevicePermission::Allow => Permission::Allowed,
                    DevicePermission::Deny => Permission::Denied,
                    DevicePermission::Ask => Permission::ToAsk,
                },
            },
            DeviceSetting::Location { to } => Doing::Location {
                to: to.map(|place| place.to_string()),
            },
            DeviceSetting::AddPhotos { files } => {
                let count = |kind| {
                    let of = files.iter().filter(|f| DeviceMedia::of(f) == Some(kind));
                    of.count() as u32
                };
                Doing::AddPhotos {
                    photos: count(DeviceMedia::Photo),
                    videos: count(DeviceMedia::Video),
                }
            }
            DeviceSetting::Quit { bundle } => Doing::Quit {
                app: self.app_name(bundle),
            },
        }
    }

    fn set_now(
        &self,
        setting: &DeviceSetting,
        expect: Option<&DeviceExpect>,
        limit_ms: u32,
    ) -> Early<DeviceReport> {
        let before = expect.map(|e| self.said_before(e)).transpose()?;
        let since = self.run.next_seq();
        let answer = match setting {
            DeviceSetting::Appearance { to } => self.set_appearance(*to)?,
            DeviceSetting::TextSize { to } => self.set_text_size(to)?,
            DeviceSetting::Permission {
                service,
                bundle,
                to,
            } => self.set_permission(service, bundle, *to)?,
            DeviceSetting::Location { to } => self.set_location(*to)?,
            DeviceSetting::AddPhotos { files } => self.add_photos(files)?,
            DeviceSetting::Quit { bundle } => self.quit(bundle)?,
        };
        if let Ok(since) = since {
            // Another command may have begun after this one.
            self.seen(|seen| seen.since = seen.since.max(Some(since)));
        }
        let (Some(expect), DeviceOutcome::Done) = (expect, answer.outcome) else {
            return Ok(answer);
        };
        let before = before.unwrap_or_default();
        let late = *self.actor != Actor::User && adds_photos(setting);
        let _turn = late.then(|| lock(&self.run.shown.acting));
        self.tell_awaited(expect);
        let until = Instant::now() + Duration::from_millis(limit_ms.into());
        let waited = self
            .perform(Action::Wait { after: None }, limit_ms)
            .and_then(|first| self.await_expected(expect, &before, false, first, until));
        let after = |then: DeviceReport| DeviceReport {
            message: format!("{} {}", answer.message, then.message),
            ..then
        };
        let result = match waited {
            Ok(result) => result,
            Err(early) => return Ok(after(self.only_unawaited(*early))),
        };
        let mut then = verdict(&self.run.shown.scrub(), &result, true, limit_ms);
        if then.message == "Waited." {
            then.message.clear();
        }
        if result.met == Some(false)
            && !before.said.is_empty()
            && matches!(expect, DeviceExpect::Appears(_))
        {
            then.message += " It was on the screen before, and nothing new says it.";
        }
        then.expected = Some(DeviceExpected {
            what: shown_expectation(expect),
            held: result.met,
        });
        if then.next.is_empty() {
            then.next.clone_from(&answer.next);
        }
        let moves = Moves::Told(&[]);
        let then = self.with_changes(then, &result, false, moves).0;
        let mut then = after(self.only_unawaited(then));
        then.message.truncate(then.message.trim_end().len());
        Ok(then)
    }

    /// The answer where the wait after a setting ended with `then`. That
    /// nothing was done is only true of the wait: the setting was made.
    pub(super) fn only_unawaited(&self, mut then: DeviceReport) -> DeviceReport {
        let why = match then.outcome {
            DeviceOutcome::NotInControl => "somebody else took control",
            DeviceOutcome::NoDevice => "the device couldn't be reached",
            DeviceOutcome::NotDone => "the wait was cut short",
            // It says itself why.
            DeviceOutcome::Unsure => "",
            _ => return then,
        };
        let theirs = then.outcome == DeviceOutcome::NotInControl;
        then.outcome = DeviceOutcome::Unsure;
        if !why.is_empty() {
            then.message = format!("Then {why}, so whether what you expect came isn't known.");
        }
        then.next = match theirs {
            true => format!("Don't set it again. {}", then.next),
            false => "Don't set it again, only look: `chasm device look`".to_owned(),
        };
        self.because("Whether what was expected came isn't known");
        then
    }

    /// Why a setting couldn't be made.
    fn not_set(&self, e: &SimError) -> Box<DeviceReport> {
        let p = e.problem();
        if self.by_hand {
            return Box::new(report(undone(e), in_words(e), p.hint));
        }
        match e {
            SimError::TimedOut(_) => self.unread(e),
            SimError::Half(_) => Box::new(report(DeviceOutcome::Unsure, p.message, LOOK)),
            _ => self.failed(&p),
        }
    }

    /// What to say of a setting that was made and can't be read back, or of
    /// anything else that may be done.
    pub(super) fn unread(&self, e: &SimError) -> Box<DeviceReport> {
        if self.by_hand {
            return Box::new(report(DeviceOutcome::Unsure, in_words(e), ""));
        }
        let why = self.plain(&e.problem().message, ERROR_TEXT);
        let what = format!("{why}, so it may be done or not.");
        Box::new(report(DeviceOutcome::Unsure, what, LOOK))
    }

    fn not_taken(&self, still: &str) -> Box<DeviceReport> {
        let what = format!("The device didn't take it: it says {still}.");
        Box::new(not_done(what, "Try it again"))
    }

    fn set_appearance(&self, to: DeviceAppearance) -> Early<DeviceReport> {
        let _turn = lock(&self.run.shown.settings.turn);
        self.may_go_on()?;
        let sims = &self.core.sims;
        let set = sims.set_appearance(self.udid, to);
        set.map_err(|e| self.not_set(&e))?;
        let now = sims.appearance(self.udid).map_err(|e| self.unread(&e))?;
        (self.core).note_settings(self.udid, |set| set.appearance = Some(now));
        self.changes(|set| set.appearance = Some(now), |by| &mut by.appearance);
        if now != to {
            return Err(self.not_taken(now.name()));
        }
        let what = format!("The appearance is {}.", to.name());
        Ok(report(DeviceOutcome::Done, what, ""))
    }

    fn set_text_size(&self, to: &str) -> Early<DeviceReport> {
        // The system takes any name and says nothing.
        if !DEVICE_TEXT_SIZES.contains(&to) {
            return Err(Box::new(not_done(
                format!("There is no text size {}.", quoted(to)),
                format!("One of {}", DEVICE_TEXT_SIZES.join(", ")),
            )));
        }
        let _turn = lock(&self.run.shown.settings.turn);
        self.may_go_on()?;
        let sims = &self.core.sims;
        let set = sims.set_text_size(self.udid, to);
        set.map_err(|e| self.not_set(&e))?;
        let now = sims.text_size(self.udid).map_err(|e| self.unread(&e))?;
        (self.core).note_settings(self.udid, |set| set.text_size = Some(now.clone()));
        self.changes(
            |set| set.text_size = Some(now.clone()),
            |by| &mut by.text_size,
        );
        if now != to {
            return Err(self.not_taken(&plain(&now, STEP_TEXT)));
        }
        // On iOS 26 one that ran before the first change isn't told of any.
        let what =
            format!("The text size is {to}. If an app that runs doesn't show it, launch it again.");
        Ok(report(DeviceOutcome::Done, what, ""))
    }

    fn set_location(&self, to: Option<DeviceLocation>) -> Early<DeviceReport> {
        let _turn = lock(&self.run.shown.settings.turn);
        self.may_go_on()?;
        let set = self.core.set_location(self.udid, to);
        if self.core.settings_of(self.udid).location == to {
            self.changes(|set| set.location = to, |by| &mut by.location);
        }
        set.map_err(|e| self.not_set(&e))?;
        let what = match to {
            Some(place) => format!("The device says it is at {place}."),
            None => "No location is set anymore.".to_owned(),
        };
        Ok(report(DeviceOutcome::Done, what, ""))
    }

    /// Where the bundle of an app is. Refuses one that isn't on the device.
    fn check_app(&self, bundle: &str) -> Early<PathBuf> {
        check_bundle(bundle).map_err(|p| self.failed(&p))?;
        let app = self.core.app_at(self.udid, bundle);
        let app = app.map_err(|e| self.failed(&e.problem()))?;
        app.ok_or_else(|| {
            let none = format!("Nothing was done: {bundle} isn't installed on the device.");
            Box::new(not_done(none, self.installed()))
        })
    }

    fn set_permission(
        &self,
        service: &str,
        bundle: &str,
        to: DevicePermission,
    ) -> Early<DeviceReport> {
        let services = || DEVICE_SERVICES.iter().map(|(name, _)| *name);
        if service == "notifications" {
            return Err(Box::new(not_done(
                "Notifications have no switch, so nothing was done.",
                "Have the app ask, and tap iOS's answer. `chasm device reset` has it ask again",
            )));
        }
        if !services().any(|name| name == service) {
            return Err(Box::new(not_done(
                format!("There is no permission {}.", quoted(service)),
                format!("One of {}", services().collect::<Vec<_>>().join(", ")),
            )));
        }
        let app = self.check_app(bundle)?;
        let sims = &self.core.sims;
        let pid = || sims.pid_at(self.udid, bundle, &app);
        let ran = pid();
        let ends = ran.is_some() && ends_apps(service);
        let mut ending = ends.then(|| self.run.shown.ending(bundle));
        // The system's own word for all doesn't reach each.
        let all: Vec<_> = match service {
            "all" => services().filter(|name| *name != "all").collect(),
            service => vec![service],
        };
        let mut set = Vec::new();
        let (mut failed, mut kept_from) = (None, None);
        for service in &all {
            if set.is_empty() {
                self.may_go_on()?;
            } else if let Some(why) = self.kept_from() {
                kept_from = Some(why);
                break;
            }
            match sims.set_permission(self.udid, service, bundle, to) {
                Ok(()) => set.push(*service),
                Err(e) => {
                    failed = Some(e);
                    break;
                }
            }
        }
        let half = matches!(failed, Some(SimError::TimedOut(_) | SimError::Half(_)));
        if let (Some(e), true, false) = (&failed, set.is_empty(), half) {
            return Err(self.not_set(e));
        }
        let what = match service {
            "all" => "everything there is a permission for",
            service => service,
        };
        let mut said = match (&failed, to) {
            _ if let Some(why) = kept_from => {
                format!("Only {} was changed, and then: {why}.", set.join(", "))
            }
            (Some(e), _) if set.is_empty() => self.not_set(e).message,
            (Some(e), _) => format!(
                "Only {} was changed, and then: {}.",
                set.join(", "),
                self.plain(&e.problem().message, ERROR_TEXT)
            ),
            (None, DevicePermission::Allow) => format!("{bundle} is allowed {what}."),
            (None, DevicePermission::Deny) => format!("{bundle} is denied {what}."),
            (None, DevicePermission::Ask) => format!("{bundle} has to ask for {what} again."),
        };
        let silent = |service: &&&str| {
            let keys = usage_keys(service);
            !keys.is_empty() && !sims.declares(&app, keys)
        };
        if to != DevicePermission::Deny && !of_system(bundle) {
            let silent: Vec<_> = all.iter().filter(silent).copied().collect();
            said += &match silent[..] {
                [] => String::new(),
                [one] => format!(
                    " Its Info.plist has no {}, without which iOS ends an app that uses it.",
                    usage_keys(one)[0]
                ),
                _ => format!(
                    " Its Info.plist doesn't say what it needs these for, and iOS ends an app \
                     that uses one of them: {}.",
                    silent.join(", ")
                ),
            };
        }
        let mut next = String::new();
        let ended = ends && has_ended(pid, ran, self.core.t.ends);
        ending.iter_mut().for_each(|ending| ending.ends = ended);
        if ended {
            said += " iOS ended the app for it.";
            next = format!("Launch it again: `chasm device launch {bundle}`");
        }
        let outcome = match failed.is_some() || kept_from.is_some() {
            false => DeviceOutcome::Done,
            true => DeviceOutcome::Unsure,
        };
        Ok(report(outcome, said, next))
    }

    fn add_photos(&self, files: &[String]) -> Early<DeviceReport> {
        let (mut photos, mut videos) = (Vec::new(), Vec::new());
        for file in files {
            let path = Path::new(file);
            let is_file = path.is_absolute() && path.is_file();
            match DeviceMedia::of(file).filter(|_| is_file) {
                Some(DeviceMedia::Photo) => photos.push(path.to_owned()),
                Some(DeviceMedia::Video) => videos.push(path.to_owned()),
                None => {
                    let (why, for_people) = match is_file {
                        true => (
                            "isn't a photo or a video",
                            "A file isn't a photo or a video",
                        ),
                        false => ("isn't a file", "A file isn't there"),
                    };
                    // Who sees the recording is told no path.
                    self.because(for_people);
                    let what = format!("Nothing was added: {} {why}.", plain(file, ERROR_TEXT));
                    return Err(Box::new(not_done(what, "")));
                }
            }
        }
        if files.is_empty() {
            return Err(Box::new(not_done("No file was named.", "")));
        }
        let _turn = lock(&self.run.shown.settings.adding);
        // Whoever asked and is gone may have taken the files away.
        self.may_go_on()?;
        self.await_library();
        let sims = &self.core.sims;
        let all: Vec<PathBuf> = photos.iter().chain(&videos).cloned().collect();
        let names = all.iter().filter_map(|f| f.file_name());
        let names: BTreeSet<_> = names.map(|n| n.to_string_lossy().into_owned()).collect();
        let names: Vec<_> = names.into_iter().collect();
        let before = sims.photos(self.udid, &names);
        // A photo and a video of one name may be one live photo.
        let mut stems = BTreeMap::<_, [u64; 2]>::new();
        for (kind, of) in [&photos, &videos].into_iter().enumerate() {
            for file in of {
                stems.entry(file.file_stem()).or_default()[kind] += 1;
            }
        }
        let least: u64 = stems.values().map(|[p, v]| p.max(v)).sum();
        self.may_go_on()?;
        let putting = lock(&self.run.shown.settings.putting);
        if self.core.is_closing(self.udid) {
            self.because("The device was closed");
            return Err(Box::new(report(
                DeviceOutcome::NoDevice,
                "Nothing was added: the device is being closed.",
                REOPEN,
            )));
        }
        let added = sims.add_photos(self.udid, &all);
        let end = Instant::now()
            + match added {
                Ok(()) => ARRIVES,
                Err(_) => ARRIVES_LATE,
            };
        let came = loop {
            let now = sims.photos(self.udid, &names);
            let came = now.zip(before.as_ref()).map(|(now, before)| {
                let more = now
                    .iter()
                    .zip(before)
                    .map(|(now, b)| now.saturating_sub(*b));
                more.collect::<Vec<_>>()
            });
            let over = Instant::now() >= end;
            // Setting its library up for the first ones, the device can't have
            // it read.
            let all = (came.as_ref()).is_some_and(|c| c.iter().sum::<u64>() >= least);
            let cut = self.run.shown.settings.cut.load(Ordering::SeqCst);
            if over || all || cut || before.is_none() {
                break came;
            }
            thread::sleep(POLL);
        };
        drop(putting);
        let some = |n: usize, what: &str| match n {
            0 => None,
            1 => Some(format!("1 {what}")),
            n => Some(format!("{n} {what}s")),
        };
        let what = [some(photos.len(), "photo"), some(videos.len(), "video")];
        let what = what.into_iter().flatten().collect::<Vec<_>>().join(" and ");
        let why = added.err();
        let missing = |came: &[u64]| {
            let came: BTreeMap<_, _> = names
                .iter()
                .map(String::as_str)
                .zip(came.iter().copied())
                .collect();
            left_out(&all, &came)
        };
        let missing = came.as_deref().map(missing).unwrap_or_default();
        let came = came.map(|came| came.iter().sum::<u64>());
        let all_came = came.is_some_and(|came| came >= least);
        let closed = !all_came && self.is_cut_off();
        if closed {
            self.because("The device was closed meanwhile");
        } else if let Some(e) = &why {
            // The tool's own words have the paths of the files.
            let why = in_words(e);
            self.because(match why.is_empty() {
                true => "The device couldn't take a file".to_owned(),
                false => why,
            });
        }
        let mut answer = match (came, &why) {
            _ if closed => {
                let what = match came {
                    None => format!("some of {what} may be in its library, which can't be read"),
                    Some(0) => format!("none of {what} came into its library"),
                    Some(came) => format!("of {what} {came} came into its library"),
                };
                let what = format!("The device was closed meanwhile: {what}.");
                let what = format!("{what}{}", named(&missing));
                match came {
                    // Whoever dropped them isn't told that none came.
                    None if self.by_hand => report(DeviceOutcome::Unsure, what, ""),
                    None => report(DeviceOutcome::NoDevice, what, REOPEN_TO_LOOK),
                    Some(_) => report(DeviceOutcome::NoDevice, what, REOPEN),
                }
            }
            (Some(0), Some(e)) => *self.not_set(e),
            (None, Some(e)) => {
                let what = match self.by_hand {
                    true => in_words(e),
                    false => format!(
                        "The device reported an error, and its library can't be read, so some of \
                         them may be in it: {}.",
                        self.plain(&e.problem().message, ERROR_TEXT)
                    ),
                };
                let next = "See in the app's photo picker whether they are there";
                report(DeviceOutcome::Unsure, what, next)
            }
            (Some(came), None) if came >= least => {
                let what = format!(
                    "Added {what} to the library. The photo picker shows the newest first, by \
                     when each was taken."
                );
                report(DeviceOutcome::Done, what, "")
            }
            (None, None) => report(
                DeviceOutcome::Unsure,
                format!("The device took {what}, but its library can't be read."),
                "See in the app's photo picker whether they are there",
            ),
            (Some(came), _) => {
                let why = match &why {
                    Some(e) if self.by_hand => format!(" {}", in_words(e)),
                    Some(e) => {
                        let why = self.plain(&e.problem().message, ERROR_TEXT);
                        format!(" It says: {why}.")
                    }
                    None => String::new(),
                };
                if came < least {
                    self.because(format!("Only {came} of {what} came into the library"));
                }
                let of = match came < least {
                    true => format!("Of {what} only {came} came into the library."),
                    false => format!(
                        "The device reported an error. Of {what} the library has {came} more."
                    ),
                };
                let named = named(&missing);
                report(
                    DeviceOutcome::Unsure,
                    format!("{of}{named}{why}"),
                    "Add those that are missing one by one, to see which the device can't read",
                )
            }
        };
        answer.left_out = missing;
        Ok(answer)
    }

    /// Waits until the device's library takes photos without listing them
    /// twice, as far as that can be had.
    fn await_library(&self) {
        let changing = &self.run.shown.settings;
        if changing.never_ready.load(Ordering::SeqCst) || !self.scans_photos() {
            return;
        }
        match self.core.sims.await_photos(self.udid, self) {
            Ok(()) | Err(SimError::Stopped) => {}
            // They come in all the same, and the next don't wait again.
            Err(e) => {
                changing.never_ready.store(true, Ordering::SeqCst);
                eprintln!("chasmd: photos for {} didn't wait: {e:?}", self.udid);
            }
        }
    }

    /// Whether the device's iOS is one that is known to look through a new
    /// photo library, and to say when it has.
    fn scans_photos(&self) -> bool {
        let Some(id) = self.core.device_of(self.udid) else {
            return false;
        };
        let device = store::device(&self.core.db(), &id).ok().flatten();
        device.is_some_and(|device| {
            let version = device.system.rsplit(' ').next().unwrap_or_default();
            let major = version.split('.').next().unwrap_or_default();
            major.parse::<u32>().is_ok_and(|major| major >= 26)
        })
    }

    /// Whether the device was shut down while photos were added, by whoever's
    /// doing.
    fn is_cut_off(&self) -> bool {
        // Its processes outlive the word to shut down by seconds.
        let is_on = |sim: &Sim| sim.udid == self.udid && sim.power == Power::On;
        self.run.shown.settings.cut.load(Ordering::SeqCst)
            || (self.core.sims.list()).is_ok_and(|all| !all.iter().any(is_on))
    }

    fn quit(&self, bundle: &str) -> Early<DeviceReport> {
        let app = self.check_app(bundle)?;
        let sims = &self.core.sims;
        let pid = || sims.pid_at(self.udid, bundle, &app);
        let ran = pid();
        if ran.is_none() {
            let what = format!("{bundle} isn't running.");
            return Ok(report(DeviceOutcome::Done, what, ""));
        }
        self.may_go_on()?;
        let mut ending = self.run.shown.ending(bundle);
        let quit = sims.quit(self.udid, bundle);
        ending.ends = has_ended(pid, ran, QUITS);
        if !ending.ends {
            quit.map_err(|e| self.not_set(&e))?;
            return Err(Box::new(report(
                DeviceOutcome::Unsure,
                format!("{bundle} was told to quit, and still runs."),
                "Try it again",
            )));
        }
        let what = format!("{bundle} quit.");
        Ok(report(DeviceOutcome::Done, what, ""))
    }

    /// How each service stands for an app, so that a change can be undone.
    pub(super) fn permissions(&self, bundle: &str) -> DeviceReport {
        let found = || -> Early<DeviceReport> {
            self.check_app(bundle)?;
            let what = format!("These are the permissions of {bundle}.");
            let next = format!(
                "To put one back: `chasm device permission allow|deny|ask SERVICE {bundle}`"
            );
            Ok(DeviceReport {
                permissions: (self.core.sims.permissions(self.udid, bundle))
                    .into_iter()
                    .map(|(service, is)| (service.to_owned(), is))
                    .collect(),
                ..report(DeviceOutcome::Done, what, next)
            })
        };
        found().unwrap_or_else(|early| *early)
    }

    pub(super) fn data(&self, bundle: &str) -> DeviceReport {
        let found = || -> Early<DeviceReport> {
            let app = self.check_app(bundle)?;
            let data = self.core.sims.data(self.udid, bundle);
            let Some(mut data) = data.map_err(|e| self.failed(&e.problem()))? else {
                let none = format!("{bundle} has no data on the device.");
                return Err(Box::new(not_done(none, self.installed())));
            };
            data.running = self.core.sims.pid_at(self.udid, bundle, &app).is_some();
            let (what, next) = match data.running {
                true => (
                    format!("{bundle} is running and may change these at any time."),
                    format!("Before you change anything: `chasm device quit {bundle}`"),
                ),
                false => (format!("{bundle} isn't running."), String::new()),
            };
            Ok(DeviceReport {
                data: Some(data),
                ..report(DeviceOutcome::Done, what, next)
            })
        };
        found().unwrap_or_else(|early| *early)
    }
}

/// While photos wait for the library.
impl Watch for Driver<'_> {
    fn stopped(&self) -> bool {
        self.may_go_on().is_err() || self.core.is_closing(self.udid)
    }

    fn says(&self, _: &str) {}
}

/// Names what is `missing`, each once.
fn named(missing: &[String]) -> String {
    let named: BTreeSet<_> = missing.iter().collect();
    let named: Vec<_> = named.iter().map(|name| plain(name, STEP_TEXT)).collect();
    match &named[..] {
        [] => String::new(),
        named => format!(" Missing: {}.", plain(&named.join(", "), ERROR_TEXT)),
    }
}

/// The names of the `files` that didn't come, going by how many `came` of
/// each name: one as often as files of it are missing. A photo and a video of
/// one name may be one live photo, which has the name of either.
fn left_out(files: &[PathBuf], came: &BTreeMap<&str, u64>) -> Vec<String> {
    let name = |file: &Path| {
        let name = file.file_name().unwrap_or_default();
        name.to_string_lossy().into_owned()
    };
    let kind = |file: &Path| DeviceMedia::of(&file.to_string_lossy());
    let mut came: BTreeMap<String, u64> = came.iter().map(|(n, c)| ((*n).to_owned(), *c)).collect();
    let paired = |file: &Path| {
        let mut others = (files.iter())
            .filter(|other| other.file_stem() == file.file_stem() && kind(other) != kind(file));
        others.any(|other| came.get(&name(other)).is_some_and(|c| *c > 0))
    };
    let singles: Vec<_> = files
        .iter()
        .filter(|f| !paired(f))
        .map(|f| name(f))
        .collect();
    let mut left = Vec::new();
    for name in singles {
        match came.get_mut(&name) {
            Some(more) if *more > 0 => *more -= 1,
            _ => left.push(name),
        }
    }
    left
}

/// Whether an app came with the system.
fn of_system(bundle: &str) -> bool {
    bundle.starts_with("com.apple.")
}

/// Whether the app that `ran`, of which `pid` tells, is gone within `limit`.
fn has_ended(pid: impl Fn() -> Option<u32>, ran: Option<u32>, limit: Duration) -> bool {
    let end = Instant::now() + limit;
    loop {
        if pid() != ran {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        thread::sleep(POLL);
    }
}

/// What differs between two readings, each as it is now: what the user set,
/// and the rest. What wasn't known before is no change.
fn changed(
    before: &DeviceSettings,
    now: &DeviceSettings,
    by_user: ByUser,
) -> (Vec<String>, Vec<String>) {
    let look = (now.appearance.zip(before.appearance)).filter(|(now, before)| now != before);
    let sizes = now.text_size.as_ref().zip(before.text_size.as_ref());
    let size = sizes.filter(|(now, before)| now != before);
    let place = (now.location != before.location).then_some(now.location);
    let look = look.map(|(now, _)| format!("the appearance to {}", now.name()));
    let size = size.map(|(now, _)| format!("the text size to {}", plain(now, STEP_TEXT)));
    let place = place.map(|now| match now {
        Some(place) => format!("the location to {place}"),
        None => "the location to none".to_owned(),
    });
    let (mut users, mut others) = (Vec::new(), Vec::new());
    for (what, by_user) in [
        (look, by_user.appearance),
        (size, by_user.text_size),
        (place, by_user.location),
    ] {
        match by_user {
            true => users.extend(what),
            false => others.extend(what),
        }
    }
    (users, others)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_file_that_did_not_come_is_named() {
        let left = |files: &[&str], came: &[(&str, u64)]| {
            let files: Vec<_> = files.iter().map(PathBuf::from).collect();
            left_out(&files, &came.iter().copied().collect())
        };
        let twins = ["x/a.png", "y/a.png"];
        assert_eq!(left(&twins, &[("a.png", 0)]), ["a.png", "a.png"]);
        assert_eq!(left(&twins, &[("a.png", 1)]), ["a.png"]);
        assert!(left(&twins, &[("a.png", 2)]).is_empty());
        // One live photo.
        let pair = ["a.jpg", "a.mov"];
        assert!(left(&pair, &[("a.jpg", 1), ("a.mov", 0)]).is_empty());
        assert_eq!(left(&pair, &[]), ["a.jpg", "a.mov"]);
    }
}
