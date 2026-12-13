//! The sheet that rewinds a session to before one of its prompts, which
//! goes back to the composer: a list of the prompts it can go back to,
//! oldest first, and under it what going back to the chosen one does to
//! the chat, the files changed since and the agent's background tasks,
//! from chasmd's preview, with the choice to restore the files.

use std::collections::HashMap;
use std::ops::Range;
use std::time::Duration;

use chasm_model::{ActionId, ItemId, SessionId};
use chasm_protocol::{ActResult, Action, FetchBody, FetchId, FetchReq, RewindFiles, RewindPreview};
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyBinding,
    KeyDownEvent, ScrollStrategy, SharedString, Task, UniformListScrollHandle, Window, actions,
    div, prelude::*, px, uniform_list,
};

use crate::actions::draft::describe;
use crate::fmt::plural;
use crate::icons::Icon;
use crate::sheet::{
    Look, button, button_off, checkbox, fetch_error, inline_error, kbd, note, sheet, small_action,
    title,
};
use crate::style;
use crate::style::Typed as _;
use crate::sync::{Acked, Fetched, SyncHub};

/// Paths or tasks a line names before counting the rest.
const NAMED: usize = 3;

/// Gap between the detail's lines, in design px.
const DETAIL_GAP: f32 = 4.;

/// The detail's height, at least: the chat's line and the files' two, which
/// is what a prompt with changed files takes. (current) and a prompt with
/// none take less and leave the rest empty.
const DETAIL_MIN: f32 = 3. * 18. + 2. * DETAIL_GAP;

/// One prompt row's height, in design px.
const ROW_HEIGHT: f32 = 30.;

/// Vertical gap between prompt rows, in design px.
const ROW_GAP: f32 = 2.;

/// Each uniform-list slot holds one row and half a gap above and below it.
const ROW_PITCH: f32 = ROW_HEIGHT + ROW_GAP;

/// The prompt list's outer height, at most: about seven rows.
const LIST_MAX: f32 = 236.;

/// Vertical padding (3 px each side) and border (1 px each side) around the
/// prompt list; each slot adds half a gap (1 px) at its top and bottom.
const LIST_CHROME_Y: f32 = 8.;

/// Characters kept from a prompt's first non-blank line; wider than a sheet
/// row fits, so truncation happens at the row's edge without cloning or
/// shaping arbitrarily long single-line prompts.
const LABEL_MAX_CHARS: usize = 200;

/// How long selection rests on a prompt before asking chasmd for its preview.
const PREVIEW_DEBOUNCE: Duration = Duration::from_millis(120);

/// Time on one selection before a pending preview needs visible feedback.
const CHECKING_DELAY: Duration = Duration::from_millis(500);

const DIGITS: [&str; 9] = ["1", "2", "3", "4", "5", "6", "7", "8", "9"];

actions!(
    rewind,
    [
        Dismiss,
        Confirm,
        ConfirmWithFiles,
        ToggleFiles,
        Previous,
        Next
    ]
);

const KEY_CONTEXT: &str = "RewindSheet";

pub fn init(cx: &mut App) {
    let ctx = Some(KEY_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("escape", Dismiss, ctx),
        KeyBinding::new("enter", Confirm, ctx),
        KeyBinding::new("shift-enter", ConfirmWithFiles, ctx),
        KeyBinding::new("tab", ToggleFiles, ctx),
        KeyBinding::new("up", Previous, ctx),
        KeyBinding::new("ctrl-p", Previous, ctx),
        KeyBinding::new("down", Next, ctx),
        KeyBinding::new("ctrl-n", Next, ctx),
    ]);
}

/// A prompt the session can be rewound to before.
#[derive(Clone, Debug, PartialEq)]
pub struct Prompt {
    pub id: ItemId,
    /// Its first non-blank line, or how many attachments it carried.
    pub label: SharedString,
    pub at_ms: i64,
}

impl Prompt {
    /// A picker entry from a user message's text and attachment count.
    pub fn from_message(id: ItemId, text: &str, attachments: usize, at_ms: i64) -> Self {
        Self {
            id,
            label: prompt_label(text, attachments),
            at_ms,
        }
    }
}

fn prompt_label(text: &str, attachments: usize) -> SharedString {
    match text.lines().find_map(|line| {
        let trimmed = line.trim();
        (!trimmed.is_empty()).then_some(trimmed)
    }) {
        Some(line) => match line.char_indices().nth(LABEL_MAX_CHARS) {
            Some((end, _)) => format!("{}…", &line[..end]).into(),
            None => line.to_owned().into(),
        },
        None => plural(attachments, "attachment", "attachments").into(),
    }
}

/// Open at the requested prompt if present, otherwise at (current).
fn start_at(prompts: &[Prompt], to: Option<&ItemId>) -> usize {
    to.and_then(|id| prompts.iter().rposition(|p| p.id == *id))
        .unwrap_or(prompts.len())
}

/// What the sheet asks of the shell: either way, to close it.
pub enum RewindEvent {
    Dismissed,
    Rewound,
}

/// What chasmd says rewinding to before a prompt would do.
enum Preview {
    Checking(FetchId),
    Ready(Box<RewindPreview>),
    /// There was no preview.
    Unavailable(String),
}

pub struct Rewind {
    hub: Entity<SyncHub>,
    session: SessionId,
    /// Oldest first.
    prompts: Vec<Prompt>,
    /// The row after the last prompt is (current).
    selected: usize,
    /// Whether rewinding restores the files too.
    files: bool,
    previews: HashMap<ItemId, Preview>,
    /// Fetch IDs currently in flight, mapping back to their prompt.
    in_flight: HashMap<FetchId, ItemId>,
    /// Fetch and feedback timers belong to the current selection.
    preview_timer: Option<Task<()>>,
    show_checking: bool,
    /// The rewind sent, until chasmd answers it.
    rewinding: Option<ActionId>,
    /// Why the last rewind didn't go ahead.
    error: Option<String>,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
}

impl EventEmitter<RewindEvent> for Rewind {}

impl Focusable for Rewind {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Rewind {
    /// The sheet over `prompts`, which aren't empty, at `to` or (current).
    pub fn new(
        session: SessionId,
        prompts: Vec<Prompt>,
        to: Option<&ItemId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let hub = SyncHub::global(cx);
        cx.subscribe(&hub, |this: &mut Self, _, acked: &Acked, cx| {
            this.acked(acked, cx)
        })
        .detach();
        cx.observe(&hub, |_, _, cx| cx.notify()).detach();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let selected = start_at(&prompts, to);
        let scroll = UniformListScrollHandle::new();
        scroll.scroll_to_item(selected, ScrollStrategy::Nearest);
        let mut this = Self {
            hub,
            session,
            selected,
            prompts,
            files: false,
            previews: HashMap::new(),
            in_flight: HashMap::new(),
            preview_timer: None,
            show_checking: false,
            rewinding: None,
            error: None,
            scroll,
            focus,
        };
        this.schedule_check(Duration::ZERO, cx);
        this
    }

    fn chosen(&self) -> Option<&Prompt> {
        self.prompts.get(self.selected)
    }

    fn preview(&self) -> Option<&Preview> {
        self.chosen().and_then(|p| self.previews.get(&p.id))
    }

    fn preview_pending(&self) -> bool {
        self.chosen().is_some() && matches!(self.preview(), None | Some(Preview::Checking(_)))
    }

    /// The chosen prompt's preview, when it can go ahead.
    fn ready(&self) -> Option<&RewindPreview> {
        match self.preview()? {
            Preview::Ready(p) if p.refused.is_none() => Some(p),
            _ => None,
        }
    }

    /// Asks for the chosen prompt's preview, unless it is had or asked.
    fn check(&mut self, cx: &mut Context<Self>) {
        if self.rewinding.is_some() {
            return;
        }
        let Some(to) = self.chosen().map(|p| p.id.clone()) else {
            return;
        };
        if self.previews.contains_key(&to) {
            return;
        }
        let what = FetchReq::RewindPreview {
            session: self.session,
            to: to.clone(),
        };
        let me = cx.weak_entity();
        let req = (self.hub).update(cx, |hub, _| hub.fetch_to(what, me, Self::fetched));
        self.in_flight.insert(req, to.clone());
        self.previews.insert(to, Preview::Checking(req));
        cx.notify();
    }

    fn schedule_check(&mut self, delay: Duration, cx: &mut Context<Self>) {
        self.preview_timer = None;
        self.show_checking = false;
        if !self.preview_pending() {
            return;
        }
        if delay.is_zero() {
            self.check(cx);
        }
        self.preview_timer = Some(cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
                let _ = this.update(cx, |this, cx| this.check(cx));
            }
            cx.background_executor()
                .timer(CHECKING_DELAY.saturating_sub(delay))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.show_checking = true;
                cx.notify();
            });
        }));
    }

    fn fetched(&mut self, fetched: &Fetched, cx: &mut Context<Self>) {
        let Some(id) = self.in_flight.remove(&fetched.req) else {
            return;
        };
        let Some(preview) = self.previews.get_mut(&id) else {
            return;
        };
        if !matches!(preview, Preview::Checking(req) if *req == fetched.req) {
            return;
        }
        *preview = match &fetched.body {
            Ok(FetchBody::RewindPreview { preview }) => Preview::Ready(Box::new(preview.clone())),
            Ok(_) => Preview::Unavailable("chasmd answered something else.".into()),
            Err(e) => Preview::Unavailable(format!("It can't be rewound: {}", fetch_error(e))),
        };
        if self.chosen().is_some_and(|p| p.id == id) {
            self.preview_timer = None;
            cx.notify();
        }
    }

    fn check_again(&mut self, cx: &mut Context<Self>) {
        if let Some(to) = self.chosen().map(|p| p.id.clone())
            && let Some(Preview::Checking(req)) = self.previews.remove(&to)
        {
            self.in_flight.remove(&req);
        }
        self.schedule_check(Duration::ZERO, cx);
    }

    fn select(&mut self, at: usize, cx: &mut Context<Self>) {
        if self.rewinding.is_some() || at > self.prompts.len() || at == self.selected {
            return;
        }
        self.selected = at;
        // Restoring files is chosen for one prompt's files at a time.
        self.files = false;
        self.error = None;
        self.scroll.scroll_to_item(at, ScrollStrategy::Nearest);
        self.schedule_check(PREVIEW_DEBOUNCE, cx);
        cx.notify();
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let at = self.selected.saturating_add_signed(by);
        self.select(at.min(self.prompts.len()), cx);
    }

    /// A digit picks that prompt, counting from the oldest.
    fn digit_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        if key.modifiers.modified() {
            return;
        }
        if let Some(n @ 1..=9) = key.key.parse::<usize>().ok().filter(|_| key.key.len() == 1) {
            cx.stop_propagation();
            if n <= self.prompts.len() {
                self.select(n - 1, cx);
            }
        }
    }

    fn toggle_files(&mut self, cx: &mut Context<Self>) {
        if self.rewinding.is_none() && self.ready().is_some_and(restorable) {
            self.files = !self.files;
            cx.notify();
        }
    }

    /// Rewinds to before the chosen prompt, restoring the files too if
    /// `files` and they differ. Asked to restore files that can't be, it
    /// doesn't rewind.
    fn confirm(&mut self, files: bool, cx: &mut Context<Self>) {
        if self.rewinding.is_some() {
            return;
        }
        let Some(preview) = self.ready() else {
            return;
        };
        if files && !matches!(preview.files, RewindFiles::Available { .. }) {
            return;
        }
        let files = files && restorable(preview);
        // Show the shared worktree warning before Shift+Enter can restore files.
        if files
            && !self.files
            && matches!(&preview.files, RewindFiles::Available { sharing, .. } if !sharing.is_empty())
        {
            self.toggle_files(cx);
            return;
        }
        if !self.hub.read(cx).state().can_act() {
            self.error = Some("chasmd isn't connected.".into());
            cx.notify();
            return;
        }
        let Some(to) = self.chosen().map(|p| p.id.clone()) else {
            return;
        };
        let action = Action::Rewind {
            session: self.session,
            to,
            files,
        };
        self.error = None;
        self.rewinding = Some(self.hub.update(cx, |hub, _| hub.act(action)));
        cx.notify();
    }

    fn acked(&mut self, acked: &Acked, cx: &mut Context<Self>) {
        if self.rewinding != Some(acked.id) {
            return;
        }
        match &acked.result {
            ActResult::Done { .. } => cx.emit(RewindEvent::Rewound),
            ActResult::Rejected { reason } => {
                self.rewinding = None;
                self.error = Some(format!("Not rewound: {}", describe(reason)));
            }
        }
        cx.notify();
    }

    fn list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.prompts.len() + 1;
        div()
            .debug_selector(|| "rewind-list".into())
            .px(style::r(4.))
            .py(style::r(3.))
            .rounded(style::radius::R8)
            .border_1()
            .border_color(style::border())
            .bg(style::bg())
            .child(
                uniform_list(
                    "rewind-list",
                    count,
                    cx.processor(|this, range: Range<usize>, _, cx| {
                        let now = crate::sidebar::now_ms();
                        range.map(|at| this.prompt_row(at, now, cx)).collect()
                    }),
                )
                .track_scroll(&self.scroll)
                .w_full()
                .h(style::r(
                    (ROW_PITCH * count as f32).min(LIST_MAX - LIST_CHROME_Y),
                )),
            )
    }

    fn prompt_row(&self, at: usize, now: i64, cx: &mut Context<Self>) -> AnyElement {
        let prompt = self.prompts.get(at);
        let selected = at == self.selected;
        div()
            .w_full()
            .h(style::r(ROW_PITCH))
            .py(style::r(ROW_GAP / 2.))
            .child(
                div()
                    .id(("rewind-prompt", at))
                    .size_full()
                    .px(style::r(8.))
                    .flex()
                    .items_center()
                    .gap(style::r(10.))
                    .rounded(style::radius::R7)
                    .cursor_pointer()
                    .when(selected, |d| d.bg(style::sel()))
                    .when(!selected, |d| d.hover(|s| s.bg(style::hover())))
                    .on_click(cx.listener(move |this, _, _, cx| this.select(at, cx)))
                    .child(
                        div()
                            .flex_none()
                            .w(style::r(10.))
                            .flex()
                            .justify_end()
                            .ty(style::ty::CAPTION.mono())
                            .text_color(style::faint())
                            .child(SharedString::new_static(
                                prompt.and_then(|_| DIGITS.get(at)).copied().unwrap_or(""),
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .ty(style::ty::LABEL)
                            .text_color(if selected {
                                style::strong()
                            } else {
                                style::text()
                            })
                            .child(prompt.map_or_else(|| "(current)".into(), |p| p.label.clone())),
                    )
                    .when_some(prompt, |row, prompt| {
                        row.child(
                            div()
                                .flex_none()
                                .ty(style::ty::CAPTION)
                                .text_color(style::faint())
                                .child(SharedString::from(
                                    match crate::sidebar::ago(prompt.at_ms, now) {
                                        ago if ago == "now" => ago,
                                        ago => format!("{ago} ago"),
                                    },
                                )),
                        )
                    }),
            )
            .into_any_element()
    }

    /// What rewinding to the chosen prompt does, or why it can't: under
    /// the list and at least [`DETAIL_MIN`] tall, so the list above it and
    /// the buttons below it stay where they are as selection moves.
    fn detail(&self, cx: &mut Context<Self>) -> gpui::Div {
        let col = div()
            .debug_selector(|| "rewind-detail".into())
            .min_h(style::r(DETAIL_MIN))
            .flex()
            .flex_col()
            .gap(style::r(DETAIL_GAP));
        if self.chosen().is_none() {
            return col
                .child(note("Nothing is rewound at (current).", style::muted()))
                .child(note(
                    "Press ↑ for the latest prompt, or choose one from the list.",
                    style::faint(),
                ));
        }
        let ready = match self.preview() {
            Some(Preview::Unavailable(message)) => {
                return col.child(inline_error(message)).child(
                    div().flex().child(
                        small_action(("rewind-again", 0), "Check again")
                            .on_click(cx.listener(|this, _, _, cx| this.check_again(cx))),
                    ),
                );
            }
            // Refused, what it would do doesn't apply: only why.
            Some(Preview::Ready(preview)) if preview.refused.is_some() => {
                return col.child(div().debug_selector(|| "rewind-refused".into()).child(note(
                    &format!(
                        "It can't be rewound: {}",
                        preview.refused.as_deref().unwrap_or_default()
                    ),
                    style::fail(),
                )));
            }
            Some(Preview::Ready(preview)) => Some(preview),
            None | Some(Preview::Checking(_)) => None,
        };
        // chasmd's count, once it has said, takes prompts Chasm didn't send.
        let after = ready.map_or(self.prompts.len() - self.selected, |p| p.prompts as usize);
        let col = col.child(
            consequence(
                "Chat",
                note(&removed_line(after), style::muted()).truncate(),
            )
            .debug_selector(|| "rewind-removed".into()),
        );
        if self.rewinding.is_some() {
            return col.child(consequence("", busy("Rewinding…", cx)));
        }
        let Some(preview) = ready else {
            return col.when(self.show_checking, |col| {
                col.child(consequence(
                    "Files",
                    busy("Looking at what changed since…", cx),
                ))
            });
        };
        col.child(
            consequence("Files", files_part(preview, self.files))
                .debug_selector(|| "rewind-files".into()),
        )
        .when(!preview.tasks.is_empty(), |col| {
            col.child(
                consequence("Agent", note(&tasks_line(&preview.tasks), style::wait()))
                    .debug_selector(|| "rewind-tasks".into()),
            )
        })
        .when_some(self.error.clone(), |col, e| col.child(inline_error(&e)))
    }
}

/// One line of the detail: what it is about, then what happens to it.
fn consequence(about: &'static str, what: impl IntoElement) -> gpui::Div {
    div()
        .flex()
        .items_start()
        .gap(style::r(10.))
        .child(
            div()
                .flex_none()
                .w(style::r(34.))
                .ty(style::ty::LABEL)
                .text_color(style::faint())
                .child(about),
        )
        .child(div().flex_1().min_w_0().child(what))
}

/// A spinner and what it waits for, one text line tall.
fn busy(what: &'static str, cx: &App) -> gpui::Div {
    let ty = style::ty::LABEL;
    div()
        .h(ty.line)
        .flex()
        .items_center()
        .gap(style::r(7.))
        .ty(ty)
        .whitespace_nowrap()
        .text_color(style::muted())
        .child(crate::icons::beside_text(
            crate::icons::status_icon(Icon::StatusRunning, style::icon::I12, style::run()),
            ty,
            cx,
        ))
        .child(what)
}

/// "3 prompts and their replies go; this one returns to the composer."
fn removed_line(after: usize) -> String {
    match after {
        1 => "This prompt and its reply go; the prompt returns to the composer.".into(),
        _ => format!("{after} prompts and their replies go; this one returns to the composer."),
    }
}

/// "Stopping the agent ends 4 background tasks: a, b, c and 1 more."
fn tasks_line(tasks: &[String]) -> String {
    let (names, rest) = named(tasks.iter().map(String::as_str), tasks.len());
    format!(
        "Stopping the agent ends {}: {names}{rest}.",
        plural(tasks.len(), "background task", "background tasks")
    )
}

/// The files changed since, which stay unless restored, and what restoring
/// them would also touch.
fn files_part(preview: &RewindPreview, restore: bool) -> gpui::Div {
    let col = div().flex().flex_col();
    match &preview.files {
        RewindFiles::Available { changed: 0, .. } => {
            col.child(note("None changed since this prompt.", style::faint()))
        }
        RewindFiles::Unavailable { reason } if reason.is_empty() => {
            col.child(note("Kept as they are.", style::faint()))
        }
        RewindFiles::Unavailable { reason } => col.child(note(
            &format!("Kept as they are; they can't be restored: {reason}"),
            style::faint(),
        )),
        RewindFiles::Available {
            paths,
            changed,
            commits_since,
            sharing,
        } => {
            // One line whatever the names' length, so the outcome under it
            // keeps its place: the names give way, the counts don't.
            let (names, rest) = changed_line(paths, *changed);
            let col = col.child(
                div()
                    .flex()
                    .child(note(&names, style::muted()).min_w_0().truncate())
                    .child(note(&rest, style::muted()).flex_none().whitespace_nowrap()),
            );
            if !restore {
                return col.child(note("Kept as they are unless restored.", style::faint()));
            }
            col.child(
                note(&restored_line(*commits_since), style::text())
                    .debug_selector(|| "rewind-restoring".into()),
            )
            .when(!sharing.is_empty(), |col| {
                col.child(
                    note(
                        &format!(
                            "Restoring can also undo edits by {} in this worktree.",
                            sharing.join(", ")
                        ),
                        style::wait(),
                    )
                    .debug_selector(|| "rewind-sharing-warning".into()),
                )
            })
        }
    }
}

/// What restoring the files does to them, and to the commits made since.
fn restored_line(commits_since: u64) -> String {
    match commits_since {
        0 => "Restored to how they were before this prompt.".into(),
        n => format!(
            "Restored to before this prompt; the branch keeps its {}.",
            plural(n as usize, "commit", "commits")
        ),
    }
}

/// "a, b, c" and " and 2 more": the first few of `total` names, and how
/// many more there are, if any.
fn named<'a>(names: impl Iterator<Item = &'a str>, total: usize) -> (String, String) {
    let named: Vec<&str> = names.take(NAMED).collect();
    let rest = match total.saturating_sub(named.len()) {
        0 => String::new(),
        rest => format!(" and {rest} more"),
    };
    (named.join(", "), rest)
}

/// "5 files changed since: a, b, c" and " and 2 more."
fn changed_line(paths: &[(char, String)], changed: u32) -> (String, String) {
    let names = paths.iter().map(|(_, p)| crate::paths::basename(p));
    let (names, rest) = named(names, changed as usize);
    (
        format!(
            "{} changed since: {names}",
            plural(changed as usize, "file", "files")
        ),
        format!("{rest}."),
    )
}

/// Whether the preview's files can be restored and differ.
fn restorable(preview: &RewindPreview) -> bool {
    matches!(preview.files, RewindFiles::Available { changed, .. } if changed > 0)
}

impl Render for Rewind {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Only a preview that can go ahead offers to.
        let ready = self.ready();
        let can_rewind = self.rewinding.is_none() && ready.is_some();
        let restore = ready.is_some_and(restorable);
        let files = self.files && restore;
        let (label, look) = if files {
            ("Rewind and restore files", Look::Danger)
        } else {
            ("Rewind", Look::Plain)
        };
        // Cancel and Rewind are always there, Rewind dimmed while there is
        // nothing to rewind to, so neither moves as selection does.
        let foot = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .when(restore, |foot| {
                foot.child(
                    checkbox("rewind-files-too", "Also restore files", Some("⇥"), files)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_files(cx))),
                )
            })
            .child(div().flex_1())
            .child(
                button("rewind-cancel", "Cancel", Look::Quiet)
                    .debug_selector(|| "rewind-cancel".into())
                    .child(kbd("esc", Look::Quiet))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(RewindEvent::Dismissed))),
            )
            .child(
                if can_rewind {
                    button("rewind-confirm", label, look)
                        .debug_selector(|| "rewind-confirm".into())
                        .on_click(cx.listener(move |this, _, _, cx| this.confirm(files, cx)))
                } else {
                    button_off("rewind-confirm", label, look)
                        .debug_selector(|| "rewind-confirm-off".into())
                }
                .child(kbd("↵", look)),
            );
        sheet(
            KEY_CONTEXT,
            &self.focus,
            window,
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(title("Rewind", ""))
                .child(self.list(cx))
                .child(self.detail(cx))
                .child(foot),
        )
        .on_key_down(cx.listener(Self::digit_key))
        .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(RewindEvent::Dismissed)))
        .on_action(cx.listener(|this, _: &Confirm, _, cx| this.confirm(this.files, cx)))
        .on_action(cx.listener(|this, _: &ConfirmWithFiles, _, cx| this.confirm(true, cx)))
        .on_action(cx.listener(|this, _: &ToggleFiles, _, cx| this.toggle_files(cx)))
        .on_action(cx.listener(|this, _: &Previous, _, cx| this.step(-1, cx)))
        .on_action(cx.listener(|this, _: &Next, _, cx| this.step(1, cx)))
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};

    use super::*;

    fn preview(refused: Option<&str>) -> RewindPreview {
        RewindPreview {
            prompts: 2,
            refused: refused.map(str::to_owned),
            files: RewindFiles::Unavailable {
                reason: String::new(),
            },
            tasks: Vec::new(),
        }
    }

    fn changed(n: u32) -> RewindPreview {
        RewindPreview {
            files: RewindFiles::Available {
                paths: vec![('M', "src/a.rs".into())],
                changed: n,
                commits_since: 0,
                sharing: Vec::new(),
            },
            ..preview(None)
        }
    }

    fn prompt(n: usize) -> Prompt {
        Prompt::from_message(
            ItemId::message_block(chasm_model::RunSeq(n as u32), "m", 0),
            &format!("prompt {n}"),
            0,
            0,
        )
    }

    fn frames(cx: &mut VisualTestContext) {
        for _ in 0..8 {
            cx.run_until_parked();
            if cx.update(|window, cx| window.simulate_next_frame(cx)) == 0 {
                break;
            }
        }
    }

    fn shows(cx: &mut VisualTestContext, selector: &'static str) -> bool {
        cx.debug_bounds(selector).is_some()
    }

    fn mount(cx: &mut TestAppContext, prompts: usize) -> (Entity<Rewind>, &mut VisualTestContext) {
        mount_at(cx, prompts, Some(prompt(prompts).id))
    }

    fn mount_at(
        cx: &mut TestAppContext,
        prompts: usize,
        to: Option<ItemId>,
    ) -> (Entity<Rewind>, &mut VisualTestContext) {
        cx.update(|cx| {
            SyncHub::init_offline(cx);
            init(cx);
        });
        cx.add_window_view(|window, cx| {
            Rewind::new(
                format!("{:026}", 1).parse().unwrap(),
                (1..=prompts).map(prompt).collect(),
                to.as_ref(),
                window,
                cx,
            )
        })
    }

    /// Gives the chosen prompt `preview`, as chasmd's answer would.
    fn answer(sheet: &Entity<Rewind>, preview: RewindPreview, cx: &mut VisualTestContext) {
        sheet.update(cx, |sheet, cx| {
            let id = sheet.chosen().unwrap().id.clone();
            sheet.previews.insert(id, Preview::Ready(Box::new(preview)));
            cx.notify();
        });
        frames(cx);
    }

    /// A refused rewind says only why: not what it would do.
    #[gpui::test]
    fn a_refused_rewind_says_only_why(cx: &mut TestAppContext) {
        let (sheet, cx) = mount(cx, 1);
        answer(
            &sheet,
            preview(Some("the agent can't go back to an earlier prompt")),
            cx,
        );
        assert!(shows(cx, "rewind-refused"));
        assert!(!shows(cx, "rewind-confirm"));

        answer(&sheet, preview(None), cx);
        assert!(!shows(cx, "rewind-refused"));
        assert!(shows(cx, "rewind-confirm"));

        // Files that can't be restored say why, in one line.
        let mut p = preview(None);
        p.files = RewindFiles::Unavailable {
            reason: "the session's directory isn't in a git repository".into(),
        };
        answer(&sheet, p, cx);
        assert!(shows(cx, "rewind-files"));
        assert!(shows(cx, "rewind-confirm"));

        // Nor with no preview at all.
        sheet.update(cx, |sheet, cx| {
            let id = sheet.chosen().unwrap().id.clone();
            let gone = Preview::Unavailable("It can't be rewound: gone".into());
            sheet.previews.insert(id, gone);
            cx.notify();
        });
        frames(cx);
        assert!(!shows(cx, "rewind-confirm"));
    }

    #[gpui::test]
    fn current_is_idle_and_one_up_selects_the_latest_prompt(cx: &mut TestAppContext) {
        let (sheet, cx) = mount_at(cx, 3, None);
        frames(cx);
        assert!(!shows(cx, "rewind-confirm"));
        assert!(!shows(cx, "rewind-removed"));
        cx.simulate_keystrokes("down enter shift-enter");
        sheet.read_with(cx, |s, _| {
            assert!(s.chosen().is_none());
            assert!(s.preview_timer.is_none());
            assert!(s.previews.is_empty());
            assert!(s.rewinding.is_none());
        });
        cx.simulate_keystrokes("up");
        assert_eq!(sheet.read_with(cx, |s, _| s.selected), 2);
        cx.simulate_keystrokes("4");
        assert_eq!(sheet.read_with(cx, |s, _| s.selected), 2);
        cx.simulate_keystrokes("down");
        assert!(sheet.read_with(cx, |s, _| s.chosen().is_none()));
    }

    /// The keys move through the prompts, the latest first chosen; each
    /// prompt chosen is checked once selection rests on it.
    #[gpui::test]
    fn the_keys_choose_a_prompt(cx: &mut TestAppContext) {
        let (sheet, cx) = mount(cx, 3);
        let at = |cx: &mut VisualTestContext| sheet.read_with(cx, |s, _| s.selected);
        let asked = |cx: &mut VisualTestContext| sheet.read_with(cx, |s, _| s.previews.len());
        frames(cx);
        assert_eq!((at(cx), asked(cx)), (2, 1));
        cx.simulate_keystrokes("up");
        assert_eq!((at(cx), asked(cx)), (1, 1));
        cx.executor().advance_clock(PREVIEW_DEBOUNCE);
        cx.run_until_parked();
        assert_eq!((at(cx), asked(cx)), (1, 2));
        cx.simulate_keystrokes("ctrl-p up");
        assert_eq!(at(cx), 0, "past the oldest");
        cx.executor().advance_clock(PREVIEW_DEBOUNCE);
        cx.run_until_parked();
        assert_eq!(asked(cx), 3);
        cx.simulate_keystrokes("down");
        assert_eq!(at(cx), 1);
        cx.simulate_keystrokes("3");
        assert_eq!((at(cx), asked(cx)), (2, 3));
        cx.simulate_keystrokes("9");
        assert_eq!(at(cx), 2, "a digit past the list");
    }

    /// Stepping across prompts before the debounce elapses asks chasmd only
    /// for the prompt selection rests on, and returning to one already
    /// checked cancels any pending fetch.
    #[gpui::test]
    fn rapid_movement_fetches_only_where_selection_rests(cx: &mut TestAppContext) {
        let (sheet, cx) = mount(cx, 5);
        let asked = |cx: &mut VisualTestContext| sheet.read_with(cx, |s, _| s.previews.len());
        frames(cx);
        assert_eq!(asked(cx), 1, "initial selection fetches at once");

        let step = PREVIEW_DEBOUNCE / 3;
        for _ in 0..4 {
            cx.simulate_keystrokes("up");
            cx.executor().advance_clock(step);
            cx.run_until_parked();
        }
        assert_eq!(asked(cx), 1, "intermediate rows aren't fetched");

        cx.executor().advance_clock(PREVIEW_DEBOUNCE);
        cx.run_until_parked();
        assert_eq!(asked(cx), 2, "final row is fetched once selection rests");
        assert!(
            sheet.read_with(cx, |s, _| s.previews.contains_key(&s.prompts[0].id)),
            "preview is for the resting prompt"
        );

        // Moving onto an unchecked row and back onto a checked one cancels
        // the pending fetch.
        cx.simulate_keystrokes("down");
        cx.executor().advance_clock(step);
        cx.simulate_keystrokes("up");
        cx.executor().advance_clock(PREVIEW_DEBOUNCE * 2);
        cx.run_until_parked();
        assert_eq!(asked(cx), 2);
    }

    /// Tab restores the files too, only when there are files to.
    #[gpui::test]
    fn tab_restores_the_files_too_only_when_they_changed(cx: &mut TestAppContext) {
        let (sheet, cx) = mount(cx, 1);
        let files = |cx: &mut VisualTestContext| sheet.read_with(cx, |s, _| s.files);
        answer(&sheet, changed(0), cx);
        cx.simulate_keystrokes("tab");
        assert!(!files(cx));
        assert!(!shows(cx, "rewind-restoring"));

        answer(&sheet, changed(2), cx);
        cx.simulate_keystrokes("tab");
        assert!(files(cx));
        cx.simulate_keystrokes("tab");
        assert!(!files(cx));
    }

    #[gpui::test]
    fn shared_worktree_warning_follows_restore_choice(cx: &mut TestAppContext) {
        let (sheet, cx) = mount(cx, 1);
        let mut p = changed(2);
        if let RewindFiles::Available { sharing, .. } = &mut p.files {
            sharing.push("Other session".into());
        }
        answer(&sheet, p, cx);
        assert!(!shows(cx, "rewind-sharing-warning"));
        cx.simulate_keystrokes("shift-enter");
        frames(cx);
        assert!(shows(cx, "rewind-sharing-warning"));
        assert!(sheet.read_with(cx, |s, _| s.error.is_none()));
        cx.simulate_keystrokes("tab");
        frames(cx);
        assert!(!shows(cx, "rewind-sharing-warning"));
    }

    /// Moving to another prompt doesn't carry the choice to restore files.
    #[gpui::test]
    fn moving_unchooses_restoring_files(cx: &mut TestAppContext) {
        let (sheet, cx) = mount(cx, 2);
        answer(&sheet, changed(2), cx);
        cx.simulate_keystrokes("tab");
        assert!(sheet.read_with(cx, |s, _| s.files));
        cx.simulate_keystrokes("up");
        answer(&sheet, changed(5), cx);
        assert!(!sheet.read_with(cx, |s, _| s.files));
    }

    /// ⇧↵ asks to restore files: where they can't be, it doesn't rewind
    /// at all. Where none changed, it rewinds (offline here, so it says
    /// chasmd isn't connected).
    #[gpui::test]
    fn shift_enter_rewinds_only_if_files_can_be_restored(cx: &mut TestAppContext) {
        let (sheet, cx) = mount(cx, 1);
        let error = |cx: &mut VisualTestContext| sheet.read_with(cx, |s, _| s.error.clone());
        let mut p = preview(None);
        p.files = RewindFiles::Unavailable {
            reason: "not in git".into(),
        };
        answer(&sheet, p, cx);
        cx.simulate_keystrokes("shift-enter");
        assert_eq!(error(cx), None);

        answer(&sheet, changed(0), cx);
        cx.simulate_keystrokes("shift-enter");
        assert_eq!(error(cx).as_deref(), Some("chasmd isn't connected."));
    }

    #[test]
    fn the_files_line_names_a_few_and_counts_the_rest() {
        let paths = |names: &[&str]| -> Vec<(char, String)> {
            names.iter().map(|n| ('M', format!("src/{n}"))).collect()
        };
        let line = |names: &[&str], changed| {
            let (names, rest) = changed_line(&paths(names), changed);
            names + &rest
        };
        assert_eq!(line(&["a.rs"], 1), "1 file changed since: a.rs.");
        assert_eq!(
            line(&["a.rs", "b.rs", "c.rs", "d.rs"], 6),
            "6 files changed since: a.rs, b.rs, c.rs and 3 more."
        );
    }

    #[test]
    fn the_lines_count_what_goes_and_what_ends() {
        assert_eq!(
            removed_line(1),
            "This prompt and its reply go; the prompt returns to the composer."
        );
        assert_eq!(
            removed_line(3),
            "3 prompts and their replies go; this one returns to the composer."
        );
        let tasks: Vec<String> = ["a", "b", "c", "d"].map(str::to_owned).into();
        assert_eq!(
            tasks_line(&tasks[..1]),
            "Stopping the agent ends 1 background task: a."
        );
        assert_eq!(
            tasks_line(&tasks),
            "Stopping the agent ends 4 background tasks: a, b, c and 1 more."
        );
        assert_eq!(
            restored_line(0),
            "Restored to how they were before this prompt."
        );
        assert_eq!(
            restored_line(2),
            "Restored to before this prompt; the branch keeps its 2 commits."
        );
    }

    /// The list, the detail and both buttons keep their place and size
    /// whatever is selected and whatever chasmd says of it; only what the
    /// detail says changes.
    #[gpui::test]
    fn selection_moves_nothing_but_the_highlight(cx: &mut TestAppContext) {
        let (sheet, cx) = mount_at(cx, 4, None);
        frames(cx);
        let layout = |cx: &mut VisualTestContext| {
            let confirm = cx
                .debug_bounds("rewind-confirm")
                .or_else(|| cx.debug_bounds("rewind-confirm-off"));
            (
                cx.debug_bounds("rewind-list").unwrap(),
                cx.debug_bounds("rewind-detail").unwrap(),
                cx.debug_bounds("rewind-cancel").unwrap(),
                confirm.expect("Rewind is always drawn"),
            )
        };
        let current = layout(cx);
        assert!(
            !shows(cx, "rewind-confirm"),
            "(current) has nothing to rewind"
        );

        let same = |what: &str, cx: &mut VisualTestContext| {
            frames(cx);
            assert_eq!(layout(cx), current, "{what}");
        };
        cx.simulate_keystrokes("up");
        same("a prompt whose preview is pending", cx);
        sheet.update(cx, |sheet, cx| {
            sheet.show_checking = true;
            cx.notify();
        });
        same("a preview that is taking a while", cx);

        answer(&sheet, changed(0), cx);
        assert!(shows(cx, "rewind-confirm"));
        same("a prompt with no files changed", cx);

        let mut files = changed(6);
        if let RewindFiles::Available { paths, .. } = &mut files.files {
            *paths = (0..4)
                .map(|n| ('M', format!("src/a_rather_long_module_name_{n}.rs")))
                .collect();
        }
        answer(&sheet, files.clone(), cx);
        assert!(shows(cx, "rewind-files"));
        same("a prompt with files changed", cx);

        cx.simulate_keystrokes("1");
        same("another prompt, pending", cx);
        answer(&sheet, preview(Some("it was compacted away")), cx);
        assert!(shows(cx, "rewind-refused"));
        same("a refused prompt", cx);

        cx.simulate_keystrokes("2");
        sheet.update(cx, |sheet, cx| {
            let id = sheet.chosen().unwrap().id.clone();
            let gone = Preview::Unavailable("It can't be rewound: gone".into());
            sheet.previews.insert(id, gone);
            cx.notify();
        });
        same("a prompt with no preview", cx);

        cx.simulate_keystrokes("down down down");
        assert!(sheet.read_with(cx, |s, _| s.chosen().is_none()));
        same("back at (current)", cx);

        // Choosing to restore files relabels Rewind, which grows leftwards
        // and pushes Cancel: the list, the detail and the buttons' row stay.
        cx.simulate_keystrokes("up");
        answer(&sheet, files, cx);
        cx.simulate_keystrokes("tab");
        frames(cx);
        assert!(shows(cx, "rewind-restoring"));
        let restoring = layout(cx);
        assert_eq!((restoring.0, restoring.1), (current.0, current.1));
        assert_eq!(restoring.3.top(), current.3.top());
    }

    #[test]
    fn the_list_starts_at_the_prompt_asked_for() {
        let prompts: Vec<Prompt> = (1..=3).map(prompt).collect();
        assert_eq!(start_at(&prompts, Some(&prompts[0].id)), 0);
        assert_eq!(start_at(&prompts, Some(&prompt(9).id)), 3);
        assert_eq!(start_at(&prompts, None), 3);
    }

    #[test]
    fn prompt_label_takes_first_non_blank_line_or_attachments_and_caps_length() {
        assert_eq!(
            prompt_label("\n  \n  hello world  \nsecond line", 0),
            "hello world"
        );
        assert_eq!(prompt_label("   \n\t", 1), "1 attachment");
        assert_eq!(prompt_label("", 3), "3 attachments");
        let long = "a".repeat(LABEL_MAX_CHARS + 50);
        let capped = prompt_label(&long, 0);
        assert_eq!(capped.chars().count(), LABEL_MAX_CHARS + 1);
        assert!(capped.ends_with('…'));
    }
}
