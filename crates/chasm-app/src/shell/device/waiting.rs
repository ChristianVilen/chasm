//! Photos and videos dropped on a device that isn't ready for them.
//!
//! Each drop is a folder of the app's data, with copies of the files and a
//! record of what waits, so that nothing is lost as the pane is hidden or the
//! app quits. Whoever removes the record adds the files, or says that they
//! weren't, which happens once.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};

use chasm_client::View;
use chasm_protocol::{DevicePhase, DevicesSnapshot, WorktreeRef};
use gpui::{Context, Window};
use serde::{Deserialize, Serialize};

use super::super::Shell;
use super::by_hand::{OLD, copies};
use super::lease::{self, Asked};

const DIR: &str = "photos-waiting";
const RECORD: &str = "waiting.json";

/// The files of one drop that wait.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Batch {
    #[serde(skip)]
    pub dir: PathBuf,
    pub worktree: WorktreeRef,
    /// Since when the device they wait for has been leased, once chasmd has
    /// said so. Another lease is of a device that was opened anew.
    pub since_ms: Option<i64>,
    /// Where each was dropped from, and its copy.
    pub files: Vec<(PathBuf, PathBuf)>,
}

impl Batch {
    /// Copies `files` for them to wait, and returns the names of those that
    /// couldn't be read.
    pub fn save(data_dir: &Path, worktree: WorktreeRef, files: &[PathBuf]) -> Vec<String> {
        let unreadable = || files.iter().map(|f| super::by_hand::name(f)).collect();
        let root = data_dir.join(DIR);
        let dir = std::fs::create_dir_all(&root)
            .and_then(|()| tempfile::Builder::new().tempdir_in(&root));
        let dir = match dir {
            Ok(dir) => dir,
            Err(why) => {
                eprintln!("chasm-app: no room for dropped files: {why}");
                return unreadable();
            }
        };
        let (copied, unread) = copies(files, dir.path());
        if copied.is_empty() {
            return unread;
        }
        // Each copy is in a folder named for its place among the files.
        let kept = copied.into_iter().filter_map(|copy| {
            let copy = PathBuf::from(copy);
            let at: usize = copy.parent()?.file_name()?.to_str()?.parse().ok()?;
            Some((files.get(at)?.clone(), copy))
        });
        let batch = Batch {
            dir: dir.path().to_owned(),
            worktree,
            since_ms: None,
            files: kept.collect(),
        };
        match batch.write() {
            Ok(()) => {
                let _ = dir.keep();
                unread
            }
            Err(why) => {
                eprintln!("chasm-app: cannot keep dropped files: {why}");
                unreadable()
            }
        }
    }

    fn write(&self) -> io::Result<()> {
        let new = self.dir.join("new");
        std::fs::write(&new, serde_json::to_vec(self)?)?;
        std::fs::rename(new, self.dir.join(RECORD))
    }

    /// Takes the files from among those that wait. Whether that was done
    /// here, and not before.
    pub fn claim(&self) -> bool {
        std::fs::remove_file(self.dir.join(RECORD)).is_ok()
    }

    pub fn remove(&self) {
        if let Err(why) = std::fs::remove_dir_all(&self.dir) {
            eprintln!("chasm-app: cannot remove copies of dropped files: {why}");
        }
    }
}

/// All that waits.
fn all(data_dir: &Path) -> Vec<Batch> {
    let entries = std::fs::read_dir(data_dir.join(DIR));
    let mut all: Vec<_> = (entries.into_iter().flatten().flatten())
        .filter_map(|entry| {
            let record = std::fs::read(entry.path().join(RECORD)).ok()?;
            let batch: Batch = serde_json::from_slice(&record).ok()?;
            let dropped = std::fs::metadata(entry.path().join(RECORD))
                .and_then(|about| about.modified())
                .ok();
            Some((
                dropped,
                Batch {
                    dir: entry.path(),
                    ..batch
                },
            ))
        })
        .collect();
    all.sort_by_key(|(dropped, _)| *dropped);
    all.into_iter().map(|(_, batch)| batch).collect()
}

/// What waits for the device of `worktree`.
pub(super) fn of(data_dir: &Path, worktree: &WorktreeRef) -> Vec<Batch> {
    let mut all = all(data_dir);
    all.retain(|batch| batch.worktree.path == worktree.path);
    all
}

pub(super) fn worktrees(data_dir: &Path) -> HashSet<WorktreeRef> {
    all(data_dir).into_iter().map(|b| b.worktree).collect()
}

/// Removes what is left of drops that nothing waits in anymore.
pub(super) fn remove_old(data_dir: &Path) {
    let entries = std::fs::read_dir(data_dir.join(DIR));
    for entry in entries.into_iter().flatten().flatten() {
        let changed = entry.metadata().and_then(|about| about.modified());
        let old = changed.is_ok_and(|at| at.elapsed().is_ok_and(|age| age > OLD));
        if old && !entry.path().join(RECORD).exists() {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Why {
    Closed,
    NotStarted,
}

/// What becomes of files that wait.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Verdict {
    Wait,
    /// They wait for the device that is leased since then.
    For(i64),
    Add,
    GiveUp(Why),
}

/// By chasmd's latest word, and what the app has asked of it since.
pub(super) fn verdict(
    since_ms: Option<i64>,
    all: &DevicesSnapshot,
    worktree: &WorktreeRef,
    asked: &Asked,
) -> Verdict {
    if !all.enabled {
        return Verdict::GiveUp(Why::Closed);
    }
    if asked.called_off {
        return Verdict::GiveUp(Why::NotStarted);
    }
    let row = lease::row_of(all, worktree);
    let leased = row.and_then(|r| Some(r.lease.as_ref()?.since_ms));
    let failed = row.is_some_and(|r| r.problem.is_some()) || asked.refused.is_some();
    let why = match failed {
        true => Why::NotStarted,
        false => Why::Closed,
    };
    let Some(since_ms) = since_ms else {
        return match leased.filter(|_| row.is_some_and(lease::is_active)) {
            Some(since_ms) => Verdict::For(since_ms),
            None if asked.opening => Verdict::Wait,
            None => Verdict::GiveUp(Why::NotStarted),
        };
    };
    let Some(row) = row.filter(|_| leased == Some(since_ms)) else {
        return Verdict::GiveUp(why);
    };
    match &row.phase {
        // One that is checked again is in use already.
        DevicePhase::Starting { .. } if !lease::is_coming(row) => Verdict::Add,
        DevicePhase::Queued { .. } | DevicePhase::Starting { .. } => Verdict::Wait,
        DevicePhase::Ready {} if row.run.as_ref().is_some_and(|run| run.locked) => Verdict::Wait,
        DevicePhase::Ready {} => Verdict::Add,
        DevicePhase::Off {} if asked.opening => Verdict::Wait,
        DevicePhase::Off {} | DevicePhase::Stopping {} => Verdict::GiveUp(why),
    }
}

impl Shell {
    /// Adds what waits for a device that is ready now, and says what never
    /// will be.
    pub(in crate::shell) fn settle_photos(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.devices.waiting.is_empty() {
            return;
        }
        let Some(topic) = self.devices.topic.as_ref() else {
            return;
        };
        let Some((View::Devices(all), true)) = self.hub.read(cx).view(topic) else {
            return;
        };
        let all = all.clone();
        for worktree in self.devices.waiting.clone() {
            let asked = self.devices.asked.get(&worktree).cloned();
            let asked = asked.unwrap_or_default();
            let batches = of(&self.paths.data_dir, &worktree);
            if batches.is_empty() {
                self.devices.waiting.remove(&worktree);
                continue;
            }
            let (mut add, mut closed, mut not_started) = (Vec::new(), Vec::new(), Vec::new());
            for mut batch in batches {
                let mut verdict_of = verdict(batch.since_ms, &all, &worktree, &asked);
                if let Verdict::For(since_ms) = verdict_of {
                    batch.since_ms = Some(since_ms);
                    if let Err(why) = batch.write() {
                        eprintln!("chasm-app: cannot keep dropped files: {why}");
                    }
                    verdict_of = verdict(batch.since_ms, &all, &worktree, &asked);
                }
                match verdict_of {
                    Verdict::Wait | Verdict::For(_) => {}
                    Verdict::Add => add.push(batch),
                    Verdict::GiveUp(Why::Closed) => closed.push(batch),
                    Verdict::GiveUp(Why::NotStarted) => not_started.push(batch),
                }
            }
            if add.is_empty() && closed.is_empty() && not_started.is_empty() {
                continue;
            }
            let pane = self.device_pane(worktree, window, cx);
            pane.update(cx, |pane, cx| {
                pane.give_up_waiting(closed, Why::Closed, cx);
                pane.give_up_waiting(not_started, Why::NotStarted, cx);
                pane.add_waiting(add, cx);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use chasm_protocol::{DeviceLease, DeviceRow, DeviceStep, ProjectId};

    use super::*;

    fn worktree() -> WorktreeRef {
        WorktreeRef {
            project: ProjectId("p".into()),
            path: "/w".into(),
        }
    }

    fn with(phase: DevicePhase, since_ms: Option<i64>) -> DevicesSnapshot {
        let row = DeviceRow {
            id: "d".into(),
            worktree: worktree(),
            base: None,
            model: "iPhone 18".into(),
            system: "iOS 27.3".into(),
            udid: None,
            phase,
            lease: since_ms.map(|since_ms| DeviceLease {
                since_ms,
                session: None,
                profile: None,
            }),
            off: Vec::new(),
            memory_bytes: None,
            lost: false,
            unused: false,
            run: None,
            settings: Default::default(),
            launched: None,
            problem: None,
        };
        DevicesSnapshot {
            enabled: true,
            devices: vec![row],
            ..DevicesSnapshot::default()
        }
    }

    #[test]
    fn photos_wait_for_the_one_opening_of_the_device() {
        let starting = DevicePhase::Starting {
            step: DeviceStep::Boot {},
            since_ms: 1,
            detail: None,
        };
        let asked = Asked::default();
        let opening = Asked {
            opening: true,
            ..Asked::default()
        };
        let called_off = Asked {
            called_off: true,
            ..Asked::default()
        };
        let of = |since, all: &DevicesSnapshot, asked| verdict(since, all, &worktree(), asked);
        let none = DevicesSnapshot {
            enabled: true,
            ..DevicesSnapshot::default()
        };
        // Before chasmd has heard of the device.
        assert_eq!(of(None, &none, &opening), Verdict::Wait);
        assert_eq!(of(None, &none, &asked), Verdict::GiveUp(Why::NotStarted));

        let coming = with(starting.clone(), Some(5));
        assert_eq!(of(None, &coming, &asked), Verdict::For(5));
        assert_eq!(of(Some(5), &coming, &asked), Verdict::Wait);
        assert_eq!(
            of(Some(5), &coming, &called_off),
            Verdict::GiveUp(Why::NotStarted)
        );
        let ready = with(DevicePhase::Ready {}, Some(5));
        assert_eq!(of(Some(5), &ready, &asked), Verdict::Add);
        // Closed, and opened again, while nobody looked.
        let again = with(DevicePhase::Ready {}, Some(9));
        assert_eq!(of(Some(5), &again, &asked), Verdict::GiveUp(Why::Closed));
        let off = with(DevicePhase::Off {}, None);
        assert_eq!(of(Some(5), &off, &asked), Verdict::GiveUp(Why::Closed));
        let stopping = with(DevicePhase::Stopping {}, Some(5));
        assert_eq!(of(Some(5), &stopping, &asked), Verdict::GiveUp(Why::Closed));
    }

    #[test]
    fn a_drop_is_kept_until_it_is_claimed_once() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let photo = dir.path().join("a.png");
        std::fs::write(&photo, "a").unwrap();
        let gone = dir.path().join("gone").join("a.png");
        let unread = Batch::save(&data, worktree(), &[gone, photo.clone()]);
        assert_eq!(unread, ["a.png"]);
        // The original may be gone by then.
        std::fs::remove_file(&photo).unwrap();
        assert_eq!(worktrees(&data), HashSet::from([worktree()]));
        let [batch] = &of(&data, &worktree())[..] else {
            panic!("one drop")
        };
        let [(from, copy)] = &batch.files[..] else {
            panic!("one file")
        };
        assert_eq!(from, &photo);
        assert_eq!(std::fs::read_to_string(copy).unwrap(), "a");
        assert!(batch.claim());
        assert!(!batch.claim());
        assert!(of(&data, &worktree()).is_empty());
    }
}
