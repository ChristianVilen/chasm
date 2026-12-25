//! The update sheet: a release's notes with Later and Restart to update,
//! what stands in the way of the restart, and What's new. It is modal and
//! takes every key while open: esc puts the update off, ⌘R restarts, and
//! j/k, the arrows, space, the page keys and g/G scroll the notes.

use chasm_ui::inline_text::{InlineText, Link, Segment};
use chasm_update::{NotUpdatable, ReleaseNotes, changelog};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding,
    Rgba, ScrollHandle, SharedString, Subscription, Window, actions, div, point, prelude::*, px,
};
use semver::Version;

use super::{Check, Mode, Phase, Updates, notes};
use crate::icons::{Icon, icon, status_icon};
use crate::shell::RestartApp;
use crate::style;
use crate::style::Typed as _;

actions!(
    update_sheet,
    [Later, LineDown, LineUp, PageDown, PageUp, Top, Bottom]
);

const KEY_CONTEXT: &str = "UpdateSheet";

/// How far j/k and the arrows scroll.
const LINE: f32 = 60.;

pub fn init(cx: &mut App) {
    let c = Some(KEY_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("escape", Later, c),
        KeyBinding::new("j", LineDown, c),
        KeyBinding::new("down", LineDown, c),
        KeyBinding::new("k", LineUp, c),
        KeyBinding::new("up", LineUp, c),
        KeyBinding::new("space", PageDown, c),
        KeyBinding::new("pagedown", PageDown, c),
        KeyBinding::new("shift-space", PageUp, c),
        KeyBinding::new("pageup", PageUp, c),
        KeyBinding::new("g", Top, c),
        KeyBinding::new("home", Top, c),
        KeyBinding::new("shift-g", Bottom, c),
        KeyBinding::new("end", Bottom, c),
    ]);
}

/// The sheet is done: the shell closes it.
pub struct Closed;

pub struct UpdateSheet {
    mode: Mode,
    updates: Entity<Updates>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    _observe: Subscription,
}

impl EventEmitter<Closed> for UpdateSheet {}

impl Focusable for UpdateSheet {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// What the sheet shows, from the controller's state.
#[derive(Clone, Debug, PartialEq)]
enum Shown {
    Checking,
    CheckFailed {
        message: String,
        network: bool,
    },
    /// A build from a checkout, and the latest release if known.
    Source {
        latest: Option<Version>,
    },
    /// A later build is installed; only a restart is left.
    Installed(String),
    Offer,
    WhatsNew {
        from: Option<Version>,
    },
    /// Nothing to show: the sheet closes.
    Nothing,
}

impl UpdateSheet {
    pub fn new(
        mode: Mode,
        updates: Entity<Updates>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let observe = cx.observe(&updates, |this: &mut Self, _, cx| {
            if this.shown(cx) == Shown::Nothing {
                cx.emit(Closed);
            }
            cx.notify();
        });
        Self {
            mode,
            updates,
            focus,
            scroll: ScrollHandle::new(),
            _observe: observe,
        }
    }

    pub fn mode(&self) -> &Mode {
        &self.mode
    }

    fn shown(&self, cx: &App) -> Shown {
        let u = self.updates.read(cx);
        if let Mode::WhatsNew { from } = &self.mode {
            return Shown::WhatsNew { from: from.clone() };
        }
        if let Some(id) = u.newer_installed() {
            return Shown::Installed(id.to_owned());
        }
        if u.source_build() {
            return Shown::Source {
                latest: u.offer().map(|o| o.version().clone()),
            };
        }
        if u.offer().is_some() {
            return Shown::Offer;
        }
        match u.check_state() {
            Check::Running { .. } => Shown::Checking,
            Check::Failed { message, network } => Shown::CheckFailed {
                message: message.clone(),
                network: *network,
            },
            Check::Idle => Shown::Nothing,
        }
    }

    fn later(&mut self, cx: &mut Context<Self>) {
        if self.updates.read(cx).restarting() {
            return;
        }
        if self.mode == Mode::Update {
            self.updates.update(cx, |u, cx| u.later(cx));
        }
        cx.emit(Closed);
    }

    /// Restart, or Discard and restart while held drafts show: the
    /// sheet shows them whenever drafts held the last restart.
    fn restart(&mut self, cx: &mut Context<Self>) {
        if self.mode == Mode::Update {
            self.updates.update(cx, |u, cx| {
                let discard = u.held().is_some();
                u.restart(discard, cx)
            });
        }
    }

    fn scroll_by(&mut self, dy: f32, cx: &mut Context<Self>) {
        let max = self.scroll.max_offset().y;
        let offset = self.scroll.offset();
        let y = (offset.y - px(dy)).clamp(-max, px(0.));
        self.scroll.set_offset(point(offset.x, y));
        cx.notify();
    }

    fn page(&self) -> f32 {
        (f32::from(self.scroll.bounds().size.height) - 40.).max(LINE)
    }

    #[cfg(test)]
    pub(super) fn scroll_y(&self) -> f32 {
        f32::from(self.scroll.offset().y)
    }
}

impl Render for UpdateSheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = self.shown(cx);
        let restart_key = crate::keymap::restart_shortcut(cx);
        let u = self.updates.read(cx);
        let have = u.current().to_string();
        let small = !matches!(shown, Shown::Offer | Shown::WhatsNew { .. });
        let body: Vec<AnyElement> = match &shown {
            Shown::Nothing => Vec::new(),
            Shown::Checking => vec![
                head("Checking for updates…", None),
                foot(
                    Some(
                        div()
                            .flex()
                            .items_center()
                            .gap(style::space::S9)
                            .child(status_icon(
                                Icon::StatusRunning,
                                style::icon::I10,
                                style::faint(),
                            ))
                            .child(SharedString::from(format!("You have {have}")))
                            .into_any_element(),
                    ),
                    None,
                    vec![later_button("Close", cx)],
                ),
            ],
            Shown::CheckFailed { message, network } => vec![
                head("Couldn't check for updates", None),
                text(
                    vec![
                        if *network {
                            "Chasm couldn't reach the release feed. It checks again on its own."
                        } else {
                            "Chasm couldn't check for updates."
                        }
                        .to_owned(),
                    ],
                    Some(message),
                ),
                foot(
                    Some(hint_text(format!("You have {have}"))),
                    None,
                    vec![
                        later_button("Close", cx),
                        button("update-retry", "Retry", Kind::Accent, None, true)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.updates.update(cx, |u, cx| u.retry(cx))
                            }))
                            .into_any_element(),
                    ],
                ),
            ],
            Shown::Source { latest } => {
                let mut lines = vec![format!(
                    "You're running Chasm built from source, `{}`. Update it from its \
                     checkout with `just install`.",
                    u.build_id()
                )];
                lines.push(match latest {
                    Some(v) => format!("Installed releases update themselves. The latest is {v}."),
                    None => "Installed releases update themselves.".to_owned(),
                });
                vec![
                    head("This build doesn't update itself", None),
                    text(lines, None),
                    foot(
                        Some(div().into_any_element()),
                        Some(
                            link("update-release-notes", "Release notes")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.mode = Mode::WhatsNew { from: None };
                                    this.scroll.set_offset(point(px(0.), px(0.)));
                                    cx.notify();
                                }))
                                .into_any_element(),
                        ),
                        vec![later_button("Close", cx)],
                    ),
                ]
            }
            Shown::Installed(id) => {
                let restarting = u.restarting();
                let mut body = vec![
                    head(&format!("Chasm {id} is installed"), None),
                    text(
                        vec![format!(
                            "This window still runs {}. Restart to run {id}; agents and \
                             terminals keep running.",
                            u.build_id()
                        )],
                        None,
                    ),
                ];
                if let Phase::RestartFailed { message, .. } = u.phase() {
                    body.push(say(
                        style::fail(),
                        "Chasm couldn't restart. Quit it and open it again.",
                        Some(message),
                    ));
                }
                let buttons = match u.held() {
                    Some(held) => {
                        body.push(held_say(held));
                        let mut b = vec![later_button("Back to drafts", cx)];
                        b.extend(restart_buttons(
                            restarting,
                            u.can_restart(),
                            "Discard and restart",
                            restart_key,
                            cx,
                        ));
                        b
                    }
                    None => {
                        restart_buttons(restarting, u.can_restart(), "Restart", restart_key, cx)
                    }
                };
                body.push(foot(Some(hint_text(String::new())), None, buttons));
                body
            }
            Shown::Offer => offer_body(u, &have, restart_key, &self.scroll, cx),
            Shown::WhatsNew { from } => {
                let current = u.current().clone();
                let after = from.clone().unwrap_or_else(|| Version::new(0, 0, 0));
                let releases = changelog::releases_between(changelog::EMBEDDED, &after, &current);
                let sub = match from {
                    Some(from) => format!("Updated from {from}{}", count(releases.len())),
                    None => "Every release so far".to_owned(),
                };
                let page = u.changelog_page();
                vec![
                    head(&format!("What's new in Chasm {current}"), Some(&sub)),
                    notes_area(&releases, &self.scroll, cx),
                    foot(
                        Some(div().into_any_element()),
                        Some(
                            link("update-changelog", "Full changelog")
                                .on_click(move |_, window, cx| {
                                    Link::Url(page.clone().into()).open(window, cx)
                                })
                                .into_any_element(),
                        ),
                        vec![
                            button("update-done", "Done", Kind::Plain, Some("esc"), true)
                                .on_click(cx.listener(|this, _, _, cx| this.later(cx)))
                                .into_any_element(),
                        ],
                    ),
                ]
            }
        };
        let viewport = window.viewport_size();
        let max_h = (viewport.height - px(72.)).min(px(660.));
        crate::sheet::modal_shell(
            crate::sheet::ModalShell {
                backdrop_id: "update-sheet".into(),
                panel_id: "update-panel".into(),
                key_context: KEY_CONTEXT,
                focus: &self.focus,
                width: style::r(if small { 480. } else { 640. }),
                align: crate::sheet::ModalAlign::Center,
                clip: true,
                stop_panel_click: false,
                in_place: false,
            },
            window,
            |panel| {
                panel
                    .max_h(max_h)
                    // A click inside doesn't reach the scrim.
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .children(body)
                    .into_any_element()
            },
        )
        .on_click(cx.listener(|this, _, _, cx| this.later(cx)))
        .on_action(cx.listener(|this, _: &Later, _, cx| this.later(cx)))
        .on_action(cx.listener(|this, _: &RestartApp, _, cx| this.restart(cx)))
        .on_action(cx.listener(|this, _: &LineDown, _, cx| this.scroll_by(LINE, cx)))
        .on_action(cx.listener(|this, _: &LineUp, _, cx| this.scroll_by(-LINE, cx)))
        .on_action(cx.listener(|this, _: &PageDown, _, cx| {
            let page = this.page();
            this.scroll_by(page, cx)
        }))
        .on_action(cx.listener(|this, _: &PageUp, _, cx| {
            let page = this.page();
            this.scroll_by(-page, cx)
        }))
        .on_action(cx.listener(|this, _: &Top, _, cx| this.scroll_by(-1e7, cx)))
        .on_action(cx.listener(|this, _: &Bottom, _, cx| this.scroll_by(1e7, cx)))
    }
}

/// The sheet of an offer, by where it stands.
fn offer_body(
    u: &Updates,
    have: &str,
    restart_key: Option<String>,
    scroll: &ScrollHandle,
    cx: &Context<UpdateSheet>,
) -> Vec<AnyElement> {
    let Some(offer) = u.offer() else {
        return Vec::new();
    };
    let version = offer.version().to_string();
    let releases: Vec<ReleaseNotes> = offer.notes();
    let n = count(releases.len());
    let not_updatable = u.target().as_ref().err();
    let sub = match not_updatable {
        Some(NotUpdatable::OtherBundle { bundle, .. }) => {
            match chasm_core::channel::Channel::current() {
                Ok(c) if c.as_str() != "stable" => {
                    format!("You have {have} on the `{}` channel{n}", c.as_str())
                }
                _ => format!("You have {have} in `{}`{n}", bundle.display()),
            }
        }
        Some(NotUpdatable::UnknownLayout { path, .. }) => {
            format!("You have {have} in `{}`{n}", path.display())
        }
        _ => format!("You have {have}{n}"),
    };
    let mut body = vec![
        head(&format!("Chasm {version} is available"), Some(&sub)),
        notes_area(&releases, scroll, cx),
    ];
    if let Some(why) = not_updatable {
        let text = if cfg!(windows) {
            "This copy can't update itself. Close Chasm and run the PowerShell installer again."
        } else if cfg!(target_os = "linux") || matches!(why, NotUpdatable::UnknownLayout { .. }) {
            "Chasm updates itself only where its installer put it. To update this copy, run \
             the release archive's `install`."
        } else {
            "Only the stable app updates itself. To update this one, install the release \
             archive over it."
        };
        body.push(say(style::faint(), text, Some(&offer.asset.name)));
        let page = u.release_page();
        body.push(foot(
            Some(hint_text(String::new())),
            None,
            vec![
                later_button("Later", cx),
                button("update-release", "Show release", Kind::Accent, None, true)
                    .on_click(move |_, window, cx| {
                        if let Some(page) = &page {
                            Link::Url(page.clone().into()).open(window, cx)
                        }
                    })
                    .into_any_element(),
            ],
        ));
        return body;
    }
    let restarting = u.restarting();
    let retry = |id: &'static str, label: &'static str, cx: &Context<UpdateSheet>| {
        button(id, label, Kind::Accent, None, true)
            .on_click(cx.listener(|this, _, _, cx| this.updates.update(cx, |u, cx| u.retry(cx))))
            .into_any_element()
    };
    let (strip, hint, buttons) = match u.phase() {
        Phase::Downloading(p) => {
            let mb = |b: u64| b as f64 / 1_000_000.;
            let hint = div()
                .debug_selector(|| "update-progress".to_owned())
                .flex()
                .items_center()
                .gap(style::space::S9)
                .child(bar(96., super::share(*p), style::accent()))
                .child(SharedString::from(format!(
                    "Downloading · {:.1} of {:.1} MB",
                    mb(p.done),
                    mb(p.total)
                )))
                .into_any_element();
            (
                None,
                Some(hint),
                restart_buttons(false, false, "Restart to update", restart_key, cx),
            )
        }
        Phase::Restarting => (
            None,
            Some(hint_text(format!(
                "Installing {version}. Agents and terminals keep running."
            ))),
            restart_buttons(true, false, "Restart to update", restart_key, cx),
        ),
        Phase::DownloadFailed(e) => (
            Some(say(
                style::wait(),
                &format!("Couldn't download {version}. Chasm tries again on its own."),
                Some(e),
            )),
            Some(hint_text(format!("You have {have}"))),
            vec![
                later_button("Later", cx),
                retry("update-retry", "Retry", cx),
            ],
        ),
        Phase::VerifyFailed(e) => (
            Some(say(
                style::fail(),
                "The download didn't pass verification, so nothing was installed.",
                Some(e),
            )),
            Some(hint_text(format!("You have {have}"))),
            vec![
                later_button("Later", cx),
                retry("update-retry", "Download again", cx),
            ],
        ),
        Phase::RestartFailed {
            swapped: true,
            message,
        } => (
            Some(say(
                style::accent(),
                &format!(
                    "Chasm {version} was installed, but Chasm couldn't restart. Quit Chasm and \
                     open it again."
                ),
                Some(message),
            )),
            Some(hint_text(String::new())),
            vec![
                later_button("Close", cx),
                button("update-quit", "Quit Chasm", Kind::Accent, None, true)
                    .on_click(|_, _, cx| crate::dev_control::quit(cx))
                    .into_any_element(),
            ],
        ),
        Phase::RestartFailed {
            swapped: false,
            message,
        } => (
            Some(say(
                style::fail(),
                &format!("Couldn't install {version}, so nothing changed."),
                Some(message),
            )),
            Some(hint_text(format!("You have {have}"))),
            vec![
                later_button("Later", cx),
                retry("update-retry", "Retry", cx),
            ],
        ),
        Phase::Ready | Phase::Idle | Phase::Available => match u.held() {
            Some(held) => (Some(held_say(held)), Some(hint_text(String::new())), {
                let mut b = vec![later_button("Back to drafts", cx)];
                b.extend(restart_buttons(
                    restarting,
                    u.can_restart(),
                    "Discard and restart",
                    restart_key,
                    cx,
                ));
                b
            }),
            None => (
                None,
                Some(hint_text(
                    "Agents and terminals keep running through the restart.".to_owned(),
                )),
                restart_buttons(
                    restarting,
                    u.can_restart(),
                    "Restart to update",
                    restart_key,
                    cx,
                ),
            ),
        },
    };
    body.extend(strip);
    body.push(foot(hint, None, buttons));
    body
}

/// Why the last restart stopped: drafts that didn't save.
fn held_say(held: usize) -> AnyElement {
    let drafts = match held {
        1 => "A draft has".to_owned(),
        n => format!("{n} drafts have"),
    };
    say(
        style::wait(),
        &format!(
            "{drafts} edits that aren't saved yet. Copy what you need, then restart to \
             discard them."
        ),
        None,
    )
}

/// Later and the restart button, or while restarting only the restart
/// button, spinning.
fn restart_buttons(
    restarting: bool,
    enabled: bool,
    label: &'static str,
    key: Option<String>,
    cx: &Context<UpdateSheet>,
) -> Vec<AnyElement> {
    if restarting {
        return vec![
            button("update-restart", "Restarting…", Kind::Primary, None, false)
                .child(status_icon(
                    Icon::StatusRunning,
                    style::icon::I10,
                    style::on_accent(),
                ))
                .flex_row_reverse()
                .into_any_element(),
        ];
    }
    let later = if label == "Discard and restart" {
        None
    } else {
        Some(later_button("Later", cx))
    };
    let restart = button("update-restart", label, Kind::Primary, None, enabled)
        .children(key.map(|k| key_cap(SharedString::from(k), Kind::Primary)))
        .when(enabled, |b| {
            b.on_click(cx.listener(|this, _, _, cx| this.restart(cx)))
        })
        .into_any_element();
    later.into_iter().chain([restart]).collect()
}

fn later_button(label: &'static str, cx: &Context<UpdateSheet>) -> AnyElement {
    button("update-later", label, Kind::Quiet, Some("esc"), true)
        .on_click(cx.listener(|this, _, _, cx| this.later(cx)))
        .into_any_element()
}

/// The count after the version the user has: none for one release or none.
fn count(n: usize) -> String {
    if n <= 1 {
        String::new()
    } else {
        format!(" · {n} releases")
    }
}

fn head(title: &str, sub: Option<&str>) -> AnyElement {
    div()
        .flex_none()
        .flex()
        .flex_col()
        .gap(style::r(3.))
        .px(style::space::S20)
        .pt(style::space::S16)
        .pb(style::space::S14)
        .child(
            div()
                .ty(style::ty::TITLE)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(style::strong())
                .child(SharedString::from(title.to_owned())),
        )
        .children(sub.map(|sub| {
            div()
                .ty(style::ty::LABEL)
                .text_color(style::muted())
                .child(marked(sub, style::panel2()))
        }))
        .into_any_element()
}

/// Markdown text, its code spans on `chip`.
fn marked(text: &str, chip: Rgba) -> InlineText {
    let segments: Vec<Segment> = notes::segments(text)
        .into_iter()
        .map(|s| match s.family {
            Some(_) => notes::code_chip(&s.text, chip.into()),
            None => s,
        })
        .collect();
    InlineText::new(segments)
}

/// Paragraphs, and a detail in mono under them.
fn text(lines: Vec<String>, detail: Option<&str>) -> AnyElement {
    div()
        .flex_none()
        .flex()
        .flex_col()
        .gap(style::space::S8)
        .px(style::space::S20)
        .pb(style::space::S16)
        .ty(style::ty::UI)
        .text_color(style::text2())
        .children(
            lines
                .iter()
                .map(|l| div().child(marked(l, style::panel2()))),
        )
        .children(detail.map(detail_text))
        .into_any_element()
}

fn detail_text(detail: &str) -> gpui::Div {
    div()
        .ty(style::ty::CAPTION.mono())
        .text_color(style::muted())
        .child(SharedString::from(detail.to_owned()))
}

/// The notes, scrolling between the head and the foot.
fn notes_area(releases: &[ReleaseNotes], scroll: &ScrollHandle, cx: &gpui::App) -> AnyElement {
    let content = if releases.is_empty() {
        div()
            .pt(style::space::S16)
            .ty(style::ty::UI)
            .text_color(style::muted())
            .child("No release notes for this build.")
    } else {
        notes::releases(releases, cx)
    };
    div()
        .relative()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .border_t_1()
        .border_color(style::border())
        .bg(style::bg())
        .child(
            div()
                .id("update-notes")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(scroll)
                .px(style::space::S20)
                .pb(style::space::S20)
                .child(content),
        )
        .child(chasm_ui::scroll_edges::scroll_edges("updates-sheet-edges", scroll).vertical())
        .into_any_element()
}

/// A strip between the notes and the foot: a dot in `tone`, what stands
/// in the way, and a detail.
fn say(tone: Rgba, message: &str, detail: Option<&str>) -> AnyElement {
    div()
        .debug_selector(|| "update-say".to_owned())
        .flex_none()
        .flex()
        .items_start()
        .gap(style::space::S10)
        .px(style::space::S20)
        .pt(style::space::S10)
        .pb(style::r(11.))
        .border_t_1()
        .border_color(style::border())
        .bg(style::panel2())
        .ty(style::ty::LABEL)
        .child(
            div()
                .flex_none()
                .mt(style::r(5.5))
                .size(style::r(7.))
                .rounded_full()
                .bg(tone),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(style::r(3.))
                .text_color(style::text())
                .child(marked(message, style::panel()))
                .children(detail.map(detail_text)),
        )
        .into_any_element()
}

fn hint_text(text: String) -> AnyElement {
    div().child(SharedString::from(text)).into_any_element()
}

/// The foot: a hint at the left, then a link, then the buttons.
fn foot(
    hint: Option<AnyElement>,
    link: Option<AnyElement>,
    buttons: Vec<AnyElement>,
) -> AnyElement {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(style::space::S8)
        .pl(style::space::S20)
        .pr(style::space::S14)
        .py(style::r(11.))
        .border_t_1()
        .border_color(style::border())
        .children(link)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .overflow_hidden()
                .whitespace_nowrap()
                .ty(style::ty::CAPTION)
                .text_color(style::faint())
                .children(hint),
        )
        .children(buttons)
        .into_any_element()
}

fn link(id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .flex_none()
        .cursor_pointer()
        .ty(style::ty::CAPTION)
        .text_color(style::muted())
        .hover(|s| s.text_color(style::text()).underline())
        .relative()
        .child(label)
        .children(crate::dev_control::maybe_target(|| id))
}

/// A progress bar `width` wide, `share` of it in `fill`.
pub fn bar(width: f32, share: f32, fill: Rgba) -> gpui::Div {
    div()
        .flex_none()
        .w(style::r(width))
        .h(style::r(3.))
        .rounded(style::radius::R1_5)
        .bg(style::wash())
        .overflow_hidden()
        .child(
            div()
                .h_full()
                .w(gpui::relative(share.clamp(0., 1.)))
                .rounded(style::radius::R1_5)
                .bg(fill),
        )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Later and Close: no box.
    Quiet,
    Plain,
    /// Restart to update.
    Primary,
    /// The way on after a failure.
    Accent,
}

fn button(
    id: &'static str,
    label: &'static str,
    kind: Kind,
    key: Option<&'static str>,
    enabled: bool,
) -> gpui::Stateful<gpui::Div> {
    let (bg, border, fg) = match kind {
        Kind::Quiet => (style::panel(), style::panel(), style::muted()),
        Kind::Plain => (style::panel2(), style::edge(), style::text()),
        Kind::Primary => (style::accent(), style::accent(), style::on_accent()),
        Kind::Accent => (style::panel2(), style::accent(), style::text()),
    };
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .relative()
        .flex_none()
        .h(style::r(26.))
        .px(style::r(11.))
        .flex()
        .items_center()
        .gap(style::r(6.))
        .rounded(style::radius::R6)
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .ty(style::ty::LABEL)
        .font_weight(if kind == Kind::Primary {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .map(|b| {
            if enabled {
                b.cursor_pointer()
                    .hover(|s| s.opacity(0.88))
                    .active(|s| s.opacity(0.76))
            } else {
                b.opacity(0.45)
            }
        })
        .child(label)
        .children(key.map(|k| key_cap(k.into(), kind)))
        .children(crate::dev_control::maybe_target(|| id))
}

/// The key that does what a button does, beside its label.
fn key_cap(key: SharedString, kind: Kind) -> gpui::Div {
    use crate::chat::ui::{Cap, kbd};
    kbd(
        key,
        match kind {
            Kind::Primary => Cap::OnAccent,
            Kind::Quiet => Cap::Outline,
            Kind::Plain | Kind::Accent => Cap::Fill,
        },
    )
}

/// The status bar item's icon.
pub fn item_icon(color: Rgba) -> gpui::Svg {
    icon(Icon::Update, style::icon::I12).text_color(color)
}
