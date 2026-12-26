//! The recordings of a worktree's device: opening, exporting and deleting
//! them.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use chasm_device_protocol::run::{self, About, Kept};
use chasm_ui::menu::{Leads, MenuItem, MenuTrigger as _, anchored_menu};
use chasm_ui::tip::Beside as _;
use gpui::{Anchor, ClickEvent, Context, Div, SharedString, Window, div, prelude::*};

use super::super::{DeviceEvent, DevicePane};
use super::pane::{Watched, local};
use super::story::Story;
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
        items.push(match timeline.exporting {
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

    /// The headings of the list, but for the sizes at its end.
    #[cfg(test)]
    pub(super) fn runs_under(&self) -> Vec<SharedString> {
        let items = self.runs_items(RunsMenu::All);
        let mut under: Vec<_> = (items.iter())
            .filter(|item| item.heading)
            .map(|item| item.label.clone())
            .collect();
        under.pop();
        under
    }

    pub(super) fn runs_button(&self, cx: &Context<Self>) -> Div {
        const OWNER: &str = "device-runs";
        let menu = self.timeline.menu.map(|menu| {
            let items = self.runs_items(menu);
            let pick = |p: &mut Self, choice, _: &mut Window, cx: &mut Context<Self>| {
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
            Pick::StopExport => {
                if let Some((_, called_off)) = &self.timeline.exporting {
                    called_off.store(true, Ordering::Relaxed);
                }
            }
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
        let story = self.timeline.story.clone();
        let Some(run) = &self.timeline.run else {
            return;
        };
        let kept = self.timeline.kept.iter().find(|k| k.dir == run.dir);
        let model = kept
            .map(|k| k.about.model.clone())
            .filter(|m| !m.is_empty());
        let name = format!(
            "{} {}",
            model.as_deref().unwrap_or("Device"),
            local(story.wall_ms(story.start)).format("%Y-%m-%d %H.%M")
        );
        let called_off = Arc::new(AtomicBool::new(false));
        self.timeline.exporting = Some((0., called_off.clone()));
        let (told, progress) = async_channel::bounded(1);
        let work = cx.background_spawn(async move {
            save(&story, &name, &|done| {
                let _ = told.try_send(done);
                !called_off.load(Ordering::Relaxed)
            })
        });
        cx.spawn(async move |this, cx| {
            while let Ok(done) = progress.recv().await {
                let _ = this.update(cx, |this, cx| {
                    if let Some((known, _)) = &mut this.timeline.exporting {
                        *known = done;
                        cx.notify();
                    }
                });
            }
            let done = work.await;
            let _ = this.update(cx, |this, cx| {
                this.timeline.exporting = None;
                match done {
                    Ok(Some(name)) => cx.emit(DeviceEvent::Done(
                        format!("Saved {name} in Downloads").into(),
                    )),
                    Ok(None) => {}
                    Err(why) => this.fail(format!("Couldn't save the video: {why}."), cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

#[cfg(not(target_os = "macos"))]
fn save(_: &Story, _: &str, _: &dyn Fn(f32) -> bool) -> Result<Option<SharedString>, String> {
    Err("only macOS can".to_owned())
}

/// Writes `story` to a new file named `name`, and returns the file's name:
/// `None` if it was called off.
#[cfg(target_os = "macos")]
fn save(
    story: &Story,
    name: &str,
    progress: &dyn Fn(f32) -> bool,
) -> Result<Option<SharedString>, String> {
    use chasm_device_capture::{ExportError, export};

    let home = crate::paths::home_dir().ok_or("there is no home directory")?;
    let dir = home.join("Downloads");
    let (size, parts) = parts(story).ok_or("there is no video of it")?;
    let file = (1..)
        .map(|n| match n {
            1 => format!("{name}.mp4"),
            n => format!("{name} {n}.mp4"),
        })
        .find(|file| !dir.join(file).exists())
        .expect("a name is free");
    match export(&dir.join(&file), size, &parts, progress) {
        Ok(()) => Ok(Some(file.into())),
        Err(ExportError::CalledOff) => Ok(None),
        Err(why) => Err(why.to_string()),
    }
}

/// How long a card stands for a gap, however long that was.
#[cfg(target_os = "macos")]
const CARD: u64 = 2 * super::story::SECOND;

/// The size of the video of `story`, and what it is made of. Gaps are cards
/// that say what is missing.
#[cfg(target_os = "macos")]
fn parts(story: &Story) -> Option<((u32, u32), Vec<chasm_device_capture::Part>)> {
    use chasm_device_capture::Part;

    // The one that most pictures have.
    let mut sizes = std::collections::HashMap::<_, usize>::new();
    for film in &story.films {
        *sizes.entry(film.index.size()).or_default() += film.index.entries().len();
    }
    let size = sizes.into_iter().max_by_key(|(size, n)| (*n, *size))?.0;
    let mut parts: Vec<(u64, Part)> = Vec::new();
    for film in &story.films {
        // A film can only be cut at its end. One that began before what was
        // left out was over has nothing that may be shown.
        let hidden = |g: &&super::story::Gap| g.why.is_kept_out() && g.to > film.t0;
        let first = story.gaps.iter().filter(hidden).map(|g| g.from).min();
        let until = first.map_or(film.end, |from| film.end.min(from));
        if until > film.t0 {
            parts.push((
                film.t0,
                Part::Film {
                    index: film.index.clone(),
                    until_ns: until - film.t0,
                },
            ));
        }
    }
    for gap in &story.gaps {
        let long = gap.to - gap.from;
        let secs = (long as f64 / super::story::SECOND as f64).round() as i64;
        let lasted = crate::fmt::duration(secs);
        parts.push((
            gap.from,
            Part::Card {
                grey: card(size, &gap.why.says(), &lasted),
                for_ns: long.min(CARD),
            },
        ));
    }
    parts.sort_by_key(|(at, _)| *at);
    Some((size, parts.into_iter().map(|(_, part)| part).collect()))
}

/// A still of `size` that says `says`, a grey level for each pixel.
#[cfg(target_os = "macos")]
fn card((width, height): (u32, u32), says: &str, lasted: &str) -> Arc<[u8]> {
    const GROUND: u8 = 28;
    let dark = || vec![GROUND; width as usize * height as usize].into();
    let font = width as f32 / 22.;
    let mut lines: Vec<String> = Vec::new();
    for word in says.split_whitespace() {
        match lines.last_mut() {
            Some(line) if line.chars().count() + word.chars().count() < 30 => {
                line.push(' ');
                line.push_str(word);
            }
            _ => lines.push(word.to_owned()),
        }
    }
    lines.push(lasted.to_owned());
    let top = height as f32 / 2. - font * 1.4 * (lines.len() as f32 - 1.) / 2.;
    let text: String = (lines.iter().enumerate())
        .map(|(n, line)| {
            let line = (line.replace('&', "&amp;"))
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            let y = top + font * 1.4 * n as f32;
            let ink = if n + 1 == lines.len() { "#999" } else { "#eee" };
            format!("<text x=\"50%\" y=\"{y}\" fill=\"{ink}\">{line}</text>")
        })
        .collect();
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\">\
         <rect width=\"100%\" height=\"100%\" fill=\"#1c1c1c\"/>\
         <g font-family=\"Helvetica\" font-size=\"{font}\" text-anchor=\"middle\">{text}</g></svg>"
    );
    match crate::chat::markup::drawn(&svg, width, height) {
        Some(rgba) => rgba.as_chunks::<4>().0.iter().map(|p| p[0]).collect(),
        None => dark(),
    }
}
