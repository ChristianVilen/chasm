//! The recordings of a worktree's device: opening, exporting and deleting
//! them.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use chasm_device_protocol::run::{self, About, Kept};
use chasm_ui::menu::{Leads, MenuItem, MenuTrigger as _, anchored_menu};
use chasm_ui::tip::Beside as _;
use gpui::{Anchor, ClickEvent, Context, Div, SharedString, Window, div, prelude::*};

use super::super::by_hand::Told;
use super::super::{DeviceEvent, DevicePane};
use super::clip::Clip;
use super::pane::{Watched, local};
use super::plan::{Plan, Wishes};
#[cfg(target_os = "macos")]
use super::save::save;
use crate::chat::ui;
use crate::icons::Icon;
use crate::style;

/// Recordings listed.
const LISTED: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::shell::device) enum RunsMenu {
    All,
    /// Whether to delete the one on show, a level into it.
    Delete,
}

/// A video that is being written.
pub(super) struct Saving {
    pub what: SharedString,
    /// How much of it is, from 0 to 1.
    pub done: f32,
    pub called_off: Arc<AtomicBool>,
    /// The clip it is of, and its run's directory.
    pub marked: Option<(Clip, PathBuf)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pick {
    Live,
    /// The recording of this number.
    Open(usize),
    Export,
    StopExport,
    Menu(RunsMenu),
    Delete,
}

/// When a recording began: "Today 14:03", "Mon 22 Dec 14:03".
fn began(since_ms: u64) -> String {
    let at = local(since_ms);
    let days = (crate::sidebar::local_now().date_naive() - at.date_naive()).num_days();
    match days {
        0 => at.format("Today %H:%M").to_string(),
        1 => at.format("Yesterday %H:%M").to_string(),
        _ => at.format("%a %-d %b %H:%M").to_string(),
    }
}

fn detail(kept: &Kept) -> String {
    let size = crate::fmt::bytes(kept.bytes);
    match &kept.ended {
        Some(ended) => {
            let secs = ended.wall_ms.saturating_sub(kept.about.since_ms) / 1000;
            format!("{} · {size}", crate::fmt::duration(secs as i64))
        }
        None => size,
    }
}

/// What a recording is of: the model, and its system where `all` have the
/// model with another too.
fn kind_among<'a>(about: &About, mut all: impl Iterator<Item = &'a About>) -> SharedString {
    if about.model.is_empty() {
        return "Unknown device".into();
    }
    let differs = |other: &About| other.model == about.model && other.system != about.system;
    match all.any(differs) && !about.system.is_empty() {
        true => format!("{} · {}", about.model, about.system).into(),
        false => about.model.clone().into(),
    }
}

impl DevicePane {
    /// Reads which recordings there are.
    pub(super) fn look_for_runs(&mut self, cx: &mut Context<Self>) {
        let paths = self.paths.clone();
        let work = cx.background_spawn(async move { run::kept(&paths) });
        self.timeline.looks = Some(cx.spawn(async move |this, cx| {
            let kept = work.await;
            let _ = this.update(cx, |this, cx| {
                this.timeline.looks = None;
                if this.timeline.kept != kept {
                    this.timeline.kept = kept;
                    cx.notify();
                }
                this.runs_known(cx);
            });
        }));
    }

    /// Looks back on the recording `kept`, whose first picture shows once it
    /// is read.
    pub(super) fn open_kept(&mut self, kept: &Kept, cx: &mut Context<Self>) {
        self.leave_for_past(cx);
        self.watch(
            Some(Watched {
                device_id: kept.device_id.clone(),
                run_id: kept.run_id.clone(),
                dir: kept.dir.clone(),
                live: kept.ended.is_none(),
                past: true,
            }),
            cx,
        );
    }

    fn runs_items(&self, menu: RunsMenu) -> Vec<MenuItem<Pick>> {
        let timeline = &self.timeline;
        let shown = timeline.run.as_ref();
        let ours: Vec<(usize, &Kept)> = (timeline.kept.iter().enumerate())
            .filter(|(_, kept)| self.timeline.is_ours(kept))
            .collect();
        let on_show = |kept: &Kept| shown.is_some_and(|run| run.dir == kept.dir);
        if menu == RunsMenu::Delete {
            let size = ours.iter().find(|(_, k)| on_show(k)).map(|(_, k)| k.bytes);
            return vec![
                MenuItem::action("Delete this recording?", Pick::Menu(RunsMenu::All))
                    .icon(Icon::ChevronLeft.path(), 14.)
                    .leads(Leads::Back),
                MenuItem::separator(),
                MenuItem::heading("Its video, log and actions can't be brought back"),
                MenuItem::action("Delete", Pick::Delete)
                    .detail(crate::fmt::bytes(size.unwrap_or_default()))
                    .danger(true),
            ];
        }
        let mut items = vec![MenuItem::heading("Recordings of this worktree")];
        // The device's own run is what live is of.
        let current = shown.filter(|run| !run.past && run.live).map(|r| &r.dir);
        let live = self.phase().is_live();
        if live {
            items.push(MenuItem::action("Live", Pick::Live).checked(!self.looking_back()));
        }
        // Each under what it is of, which stands once for those in a row.
        let mut under = None;
        let listed = (ours.iter())
            .filter(|(_, k)| Some(&k.dir) != current)
            .take(LISTED);
        for (number, kept) in listed {
            let kind = kind_among(&kept.about, ours.iter().map(|(_, k)| &k.about));
            if under.as_ref() != Some(&kind) {
                items.push(MenuItem::heading(kind.clone()));
                under = Some(kind);
            }
            items.push(
                MenuItem::action(began(kept.about.since_ms), Pick::Open(*number))
                    .detail(detail(kept))
                    .checked(on_show(kept)),
            );
        }
        if ours.is_empty() {
            items.push(MenuItem::action("None yet", Pick::Live).enabled(false));
        }
        items.push(MenuItem::separator());
        let films = !timeline.story.films.is_empty() && cfg!(target_os = "macos");
        items.push(match timeline.saving {
            Some(_) => MenuItem::action("Stop saving the video", Pick::StopExport),
            None => MenuItem::action("Save this one to Downloads", Pick::Export)
                .detail("MP4")
                .enabled(films),
        });
        let over = ours.iter().any(|(_, k)| on_show(k) && k.ended.is_some());
        items.push(
            MenuItem::action("Delete this one", Pick::Menu(RunsMenu::Delete))
                .enabled(over)
                .leads(Leads::In),
        );
        items.push(MenuItem::separator());
        let sum = |all: &mut dyn Iterator<Item = u64>| crate::fmt::bytes(all.sum());
        items.push(MenuItem::heading(format!(
            "{} on disk, {} for all worktrees",
            sum(&mut ours.iter().map(|(_, k)| k.bytes)),
            sum(&mut timeline.kept.iter().map(|k| k.bytes)),
        )));
        items
    }

    pub(super) fn runs_button(&self, cx: &Context<Self>) -> Div {
        const OWNER: &str = "device-runs";
        let menu = self.timeline.menu.map(|menu| {
            let items = self.runs_items(menu);
            let pick = |p: &mut Self, choice, window: &mut Window, cx: &mut Context<Self>| {
                // Looking back is by the pane's keys.
                if !matches!(choice, Pick::Menu(_)) {
                    window.focus(&p.focus, cx);
                }
                p.pick_run(choice, cx)
            };
            anchored_menu(Self::menu(
                OWNER,
                &items,
                |p| p.timeline.menu = None,
                pick,
                cx,
            ))
            .anchor(Anchor::BottomLeft)
            .offset_y(-style::r(4.))
        });
        div()
            .relative()
            .flex_none()
            .child(
                ui::icon_button(OWNER, Icon::Video, true)
                    .tooltip_beside(|_, cx| crate::tooltip::text("Recordings", cx))
                    .on_menu_click(
                        OWNER,
                        cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.timeline.menu = match this.timeline.menu {
                                Some(_) => None,
                                None => Some(RunsMenu::All),
                            };
                            this.look_for_runs(cx);
                            cx.notify();
                        }),
                    ),
            )
            .children(menu.map(|menu| div().absolute().top_0().left_0().child(menu)))
    }

    fn pick_run(&mut self, pick: Pick, cx: &mut Context<Self>) {
        match pick {
            Pick::Live => self.go_live(cx),
            Pick::Open(number) => {
                if let Some(kept) = self.timeline.kept.get(number).cloned() {
                    self.open_kept(&kept, cx)
                }
            }
            Pick::Export => self.export(cx),
            Pick::StopExport => self.stop_saving(),
            Pick::Menu(menu) => self.timeline.menu = Some(menu),
            Pick::Delete => self.delete_run(cx),
        }
    }

    fn delete_run(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = self.timeline.run.as_ref().map(|run| run.dir.clone()) else {
            return;
        };
        self.watch(None, cx);
        let target = self.target().cloned();
        self.follow_run(target.as_ref(), cx);
        let work = cx.background_spawn(async move { run::delete(&dir) });
        cx.spawn(async move |this, cx| {
            let done = work.await;
            let _ = this.update(cx, |this, cx| {
                match done {
                    Ok(true) => cx.emit(DeviceEvent::Done("Recording deleted".into())),
                    Ok(false) => this.fail("It is still being recorded.", cx),
                    Err(why) => this.fail(format!("Couldn't delete the recording: {why}"), cx),
                }
                this.look_for_runs(cx);
            });
        })
        .detach();
    }

    /// Writes the run on show to the user's downloads as one video.
    fn export(&mut self, cx: &mut Context<Self>) {
        let story = &self.timeline.story;
        let plan = Plan::of(story, story.start, story.end, Wishes::default());
        let began = local(story.wall_ms(story.start)).format("%Y-%m-%d %H.%M");
        let name = format!("{} {began}", self.recorded_model());
        self.save_video(plan, name, "Saving the recording".into(), "video", cx);
    }

    /// The model that the run on show is of.
    pub(super) fn recorded_model(&self) -> String {
        let run = self.timeline.run.as_ref();
        let kept = run.and_then(|run| self.timeline.kept.iter().find(|k| k.dir == run.dir));
        kept.map(|k| k.about.model.clone())
            .filter(|model| !model.is_empty())
            // The list may not have been read yet for the one that is open.
            .or_else(|| {
                let open = self
                    .told
                    .kind
                    .as_ref()
                    .filter(|_| run.is_some_and(|run| !run.past));
                open.map(|(model, _)| model.to_string())
            })
            .unwrap_or_else(|| "Device".to_owned())
    }

    /// Writes the video of `plan` to the user's downloads, to a new file named
    /// `name`. It goes on wherever the user looks; `what` is said meanwhile.
    pub(super) fn save_video(
        &mut self,
        plan: Option<Plan>,
        name: String,
        what: SharedString,
        of: &'static str,
        cx: &mut Context<Self>,
    ) {
        let Some(plan) = plan else {
            return self.fail("There is no video of it.", cx);
        };
        // What came of the one before is past.
        self.by_hand.saved = Default::default();
        let story = self.timeline.story.clone();
        // Of this thread only.
        let theme = style::current().id;
        let called_off = Arc::new(AtomicBool::new(false));
        self.timeline.saving = Some(Saving {
            what,
            done: 0.,
            called_off: called_off.clone(),
            marked: None,
        });
        let (told, progress) = async_channel::bounded(1);
        let work = cx.background_spawn(async move {
            style::with_scheme(theme, || {
                save(&story, &plan, &name, &|done| {
                    let _ = told.try_send(done);
                    !called_off.load(Ordering::Relaxed)
                })
            })
        });
        cx.spawn(async move |this, cx| {
            while let Ok(done) = progress.recv().await {
                let _ = this.update(cx, |this, cx| {
                    if let Some(saving) = &mut this.timeline.saving
                        // What nobody can see isn't drawn.
                        && (saving.done * 100.) as u32 != (done * 100.) as u32
                    {
                        saving.done = done;
                        cx.notify();
                    }
                });
            }
            let done = work.await;
            let _ = this.update(cx, |this, cx| {
                let saving = this.timeline.saving.take();
                if !matches!(done, Ok(Some(_)))
                    && let Some(saving) = saving
                {
                    this.mark_again(saving);
                }
                match done {
                    Ok(Some(file)) => {
                        let name = file.file_name().unwrap_or_default().to_string_lossy();
                        let says = format!("Saved {name} in Downloads").into();
                        let failed = false;
                        let shorter = vec![
                            format!("Saved the {of} in Downloads").into(),
                            "Saved".into(),
                        ];
                        this.tell_saved(
                            Told {
                                says,
                                shorter,
                                failed,
                            },
                            Some(file),
                            cx,
                        );
                    }
                    Ok(None) => {}
                    Err(why) => {
                        let says = format!("Couldn't save the {of} to Downloads: {why}").into();
                        let failed = true;
                        let shorter = Vec::new();
                        this.tell_saved(
                            Told {
                                says,
                                shorter,
                                failed,
                            },
                            None,
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(in crate::shell::device) fn saves_video(&self) -> bool {
        self.timeline.saving.is_some()
    }

    /// Calls off the video that is being saved.
    pub(super) fn stop_saving(&mut self) {
        if let Some(saving) = &self.timeline.saving {
            saving.called_off.store(true, Ordering::Relaxed);
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn save(
    _: &super::story::Story,
    _: &Plan,
    _: &str,
    _: &dyn Fn(f32) -> bool,
) -> Result<Option<PathBuf>, String> {
    Err("only macOS can".to_owned())
}
