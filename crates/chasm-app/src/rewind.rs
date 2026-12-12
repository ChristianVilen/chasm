//! The sheet that rewinds a session to before one of its prompts, which
//! goes back to the composer: a list of the prompts it can go back to,
//! oldest first, with the chosen one's files changed since and the choice
//! to restore them, and the agents the rewound part started, which go
//! with it, from chasmd's preview of it.

use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use chasm_model::{ActionId, ItemId, SessionId};
use chasm_protocol::{
    ActResult, Action, FetchBody, FetchId, FetchReq, RewindFiles, RewindPreview, RewoundAgent,
};
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyBinding,
    KeyDownEvent, Pixels, ScrollStrategy, SharedString, Task, UniformListScrollHandle, Window,
    actions, div, prelude::*, px, uniform_list,
};

use crate::actions::draft::describe;
use crate::fmt::plural;
use crate::icons::Icon;
use crate::sheet::{
    Look, block, button, checkbox, checking, fetch_error, inline_error, kbd, line, note, sheet,
    title,
};
use crate::style;
use crate::style::Typed as _;
use crate::sync::{Acked, Fetched, SyncHub};

/// Paths the files line names before counting the rest.
const PATHS_NAMED: usize = 3;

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

/// Where the list starts: at `to` among `prompts`, else at the latest.
pub fn start_at(prompts: &[Prompt], to: &ItemId) -> usize {
    (prompts.iter().rposition(|p| p.id == *to)).unwrap_or(prompts.len().saturating_sub(1))
}

/// What the sheet asks of the shell: either way, to close it.
pub enum RewindEvent {
    Dismissed,
    /// Rewound; the branches of the agents it removed that it kept, which
    /// have commits their bases lack.
    Rewound {
        kept_branches: Vec<String>,
    },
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
    selected: usize,
    /// Whether rewinding restores the files too.
    files: bool,
    previews: HashMap<ItemId, Preview>,
    /// Fetch IDs currently in flight, mapping back to their prompt.
    in_flight: HashMap<FetchId, ItemId>,
    /// Fetch and feedback timers belong to the current selection.
    preview_timer: Option<Task<()>>,
    show_checking: bool,
    /// Space to reserve while the next selection's preview is pending.
    body_height: Rc<Cell<Pixels>>,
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
    /// The sheet over `prompts`, which aren't empty, at `selected`.
    pub fn new(
        session: SessionId,
        prompts: Vec<Prompt>,
        selected: usize,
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
        let selected = selected.min(prompts.len().saturating_sub(1));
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
            body_height: Rc::default(),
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
        matches!(self.preview(), None | Some(Preview::Checking(_)))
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
        if self.rewinding.is_some() || at >= self.prompts.len() || at == self.selected {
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
        self.select(at.min(self.prompts.len().saturating_sub(1)), cx);
    }

    /// A digit picks that prompt, counting from the oldest.
    fn digit_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        if key.modifiers.modified() {
            return;
        }
        if let Some(n @ 1..=9) = key.key.parse::<usize>().ok().filter(|_| key.key.len() == 1) {
            cx.stop_propagation();
            self.select(n - 1, cx);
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
            ActResult::Done { .. } => {
                let kept_branches = (self.ready().into_iter())
                    .flat_map(|p| &p.agents)
                    .filter_map(|a| a.keeps_branch.clone())
                    .collect();
                cx.emit(RewindEvent::Rewound { kept_branches })
            }
            ActResult::Rejected { reason } => {
                self.rewinding = None;
                self.error = Some(format!("Not rewound: {}", describe(reason)));
            }
        }
        cx.notify();
    }

    fn list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.prompts.len();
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
        let prompt = &self.prompts[at];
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
                                DIGITS.get(at).copied().unwrap_or(""),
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
                            .child(prompt.label.clone()),
                    )
                    .child(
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
                    ),
            )
            .into_any_element()
    }

    /// What rewinding to the chosen prompt does, or why it can't.
    fn body(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        if self.rewinding.is_some() {
            return checking("Rewinding…", cx);
        }
        let col = || div().flex().flex_col().gap(px(10.));
        match self.preview() {
            None | Some(Preview::Checking(_)) => div()
                .min_h(self.body_height.get())
                .when(self.show_checking, |body| {
                    body.child(checking("Looking at what changed since…", cx))
                })
                .into_any_element(),
            Some(Preview::Unavailable(message)) => inline_error(message).into_any_element(),
            // Refused, what it would do doesn't apply: only why.
            Some(Preview::Ready(preview)) if preview.refused.is_some() => div()
                .debug_selector(|| "rewind-refused".into())
                .child(note(
                    &format!(
                        "It can't be rewound: {}",
                        preview.refused.as_deref().unwrap_or_default()
                    ),
                    style::fail(),
                ))
                .into_any_element(),
            Some(Preview::Ready(preview)) => {
                let mut c = col();
                if !preview.tasks.is_empty() {
                    let rows = (preview.tasks.iter())
                        .map(|t| line("•", style::muted(), t.clone(), String::new()))
                        .collect();
                    c = c.child(block(
                        Icon::Warn,
                        "Stopping the agent ends its background tasks".into(),
                        style::wait(),
                        rows,
                    ));
                }
                c.children(agents_part(&preview.agents))
                    .children(files_part(preview, self.files))
                    .when_some(self.error.clone(), |c, e| c.child(inline_error(&e)))
                    .into_any_element()
            }
        }
    }
}

/// The agents the rewound part started, which the rewind stops and
/// removes; none if it started none.
fn agents_part(agents: &[RewoundAgent]) -> Option<gpui::AnyElement> {
    if agents.is_empty() {
        return None;
    }
    let rows = agents
        .iter()
        .map(|a| line("•", style::muted(), a.name.clone(), agent_detail(a)))
        .collect();
    Some(
        div()
            .debug_selector(|| "rewind-agents".into())
            .child(block(
                Icon::Warn,
                agents_heading(agents),
                style::wait(),
                rows,
            ))
            .into_any_element(),
    )
}

/// "Also stops and removes 2 agents it started: scene, fish."
fn agents_heading(agents: &[RewoundAgent]) -> String {
    let names: Vec<&str> = agents.iter().map(|a| a.name.as_str()).collect();
    format!(
        "Also stops and removes {} it started: {}",
        plural(agents.len(), "agent", "agents"),
        names.join(", ")
    )
}

/// What becomes of an agent: whether it works now, and of its worktree and
/// branch.
fn agent_detail(agent: &RewoundAgent) -> String {
    let state = if agent.working { "working" } else { "idle" };
    match (&agent.worktree, &agent.keeps_branch) {
        (Some(_), Some(branch)) => format!(
            "{state}; worktree removed, branch {branch} kept: it has commits not on its base"
        ),
        (Some(_), None) => format!("{state}; worktree and branch removed"),
        (None, _) => format!("{state}; archived"),
    }
}

/// The toast after a rewind that kept the branches `kept` of the agents it
/// removed.
pub fn kept_toast(kept: &[String]) -> Option<String> {
    match kept {
        [] => None,
        [one] => Some(format!(
            "Kept branch {one}: it has commits not on its base."
        )),
        many => Some(format!(
            "Kept branches {}: they have commits not on their bases.",
            many.join(", ")
        )),
    }
}

/// A line on the files changed since, which stay unless restored, and
/// what restoring them would also touch; none if nothing changed.
fn files_part(preview: &RewindPreview, restore: bool) -> Option<gpui::AnyElement> {
    let col = div()
        .debug_selector(|| "rewind-files".into())
        .flex()
        .flex_col()
        .gap(px(4.));
    match &preview.files {
        RewindFiles::Available { changed: 0, .. } => None,
        RewindFiles::Unavailable { reason } if reason.is_empty() => None,
        RewindFiles::Unavailable { reason } => Some(
            col.child(note(
                &format!("Files stay as they are; they can't be restored: {reason}"),
                style::faint(),
            ))
            .into_any_element(),
        ),
        RewindFiles::Available {
            paths,
            changed,
            commits_since,
            sharing,
        } => {
            let mut col = col.child(note(&changed_line(paths, *changed), style::faint()));
            if !restore {
                return Some(
                    col.child(note(
                        "Rewinding keeps your files as they are.",
                        style::faint(),
                    ))
                    .into_any_element(),
                );
            }
            if *commits_since > 0 {
                col = col.child(note(
                    &format!(
                        "The branch and the {} made since this prompt stay unchanged.",
                        plural(*commits_since as usize, "commit", "commits")
                    ),
                    style::faint(),
                ));
            }
            if !sharing.is_empty() {
                col = col.child(
                    note(
                        &format!(
                            "Restoring files can also undo edits by {} in this worktree.",
                            sharing.join(", ")
                        ),
                        style::wait(),
                    )
                    .debug_selector(|| "rewind-sharing-warning".into()),
                );
            }
            Some(col.into_any_element())
        }
    }
}

/// "N files changed since this prompt: a, b, c and 2 more."
fn changed_line(paths: &[(char, String)], changed: u32) -> String {
    let named: Vec<&str> = (paths.iter().take(PATHS_NAMED))
        .map(|(_, p)| crate::paths::basename(p))
        .collect();
    let rest = (changed as usize).saturating_sub(named.len());
    let list = match rest {
        0 => named.join(", "),
        _ => format!("{} and {rest} more", named.join(", ")),
    };
    format!(
        "{} changed since this prompt: {list}.",
        plural(changed as usize, "file", "files")
    )
}

/// Whether the preview's files can be restored and differ.
fn restorable(preview: &RewindPreview) -> bool {
    matches!(preview.files, RewindFiles::Available { changed, .. } if changed > 0)
}

impl Render for Rewind {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let waiting = self.rewinding.is_some();
        let pending = self.preview_pending();
        // Only a preview that can go ahead offers to.
        let review = (!waiting).then(|| self.ready().map(restorable)).flatten();
        let files = self.files && review == Some(true);
        let retry = !waiting && matches!(self.preview(), Some(Preview::Unavailable(_)));
        let mut foot = div().flex().items_center().gap(px(8.));
        if review == Some(true) {
            foot = foot.child(
                checkbox("rewind-files-too", "Also restore files", Some("⇥"), files)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_files(cx))),
            );
        }
        foot = foot.child(div().flex_1()).child(
            button("rewind-cancel", "Cancel", Look::Quiet)
                .child(kbd("esc", Look::Quiet))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(RewindEvent::Dismissed))),
        );
        if review.is_some() || pending {
            let (label, look) = if files {
                ("Rewind and restore files", Look::Danger)
            } else {
                ("Rewind", Look::Plain)
            };
            foot = foot.child(
                button("rewind-confirm", label, look)
                    .debug_selector(|| "rewind-confirm".into())
                    .child(kbd("↵", look))
                    .when(pending, |b| b.opacity(0.45).cursor_default())
                    .when(!pending, |b| {
                        b.on_click(cx.listener(move |this, _, _, cx| this.confirm(files, cx)))
                    }),
            );
        } else if retry {
            foot = foot.child(
                button("rewind-again", "Check again", Look::Plain)
                    .on_click(cx.listener(|this, _, _, cx| this.check_again(cx))),
            );
        }
        // chasmd's count, once it has said, takes prompts Chasm didn't send.
        let after = match self.preview() {
            Some(Preview::Ready(p)) => p.prompts as usize,
            _ => self.prompts.len() - self.selected,
        };
        let body = div()
            .child(self.body(cx))
            .when(!pending && !waiting, |body| {
                let height = self.body_height.clone();
                body.on_children_prepainted(move |children, _, _| {
                    if let Some(bounds) = children.first() {
                        height.set(bounds.size.height);
                    }
                })
            });
        sheet(
            KEY_CONTEXT,
            &self.focus,
            window,
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(title("Rewind", ""))
                .child(div().debug_selector(|| "rewind-removed".into()).child(note(
                    &format!(
                        "The chat goes back to before the chosen prompt, which returns to the \
                         composer: {} {} go.",
                        plural(after, "prompt", "prompts"),
                        if after == 1 {
                            "and its reply"
                        } else {
                            "and their replies"
                        }
                    ),
                    style::muted(),
                )))
                .child(self.list(cx))
                .child(body)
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
            agents: Vec::new(),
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
        cx.update(|cx| {
            SyncHub::init_offline(cx);
            init(cx);
        });
        cx.add_window_view(|window, cx| {
            Rewind::new(
                format!("{:026}", 1).parse().unwrap(),
                (1..=prompts).map(prompt).collect(),
                prompts - 1,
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

        assert!(!shows(cx, "rewind-agents"));

        // The agents it started are listed as going with it.
        let mut p = preview(None);
        p.agents = vec![agent("scene", true, None)];
        answer(&sheet, p, cx);
        assert!(shows(cx, "rewind-agents"));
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
        assert!(!shows(cx, "rewind-files"));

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

    fn agent(name: &str, working: bool, keeps: Option<&str>) -> RewoundAgent {
        RewoundAgent {
            session: format!("{:026}", 2).parse().unwrap(),
            name: name.into(),
            working,
            worktree: Some(chasm_protocol::WorktreeRef {
                project: chasm_protocol::ProjectId("p".into()),
                path: format!("/w/{name}"),
            }),
            keeps_branch: keeps.map(Into::into),
        }
    }

    /// The agents line names each, and says which branch stays and why;
    /// the toast after says it again.
    #[test]
    fn the_agents_line_says_what_goes_and_which_branch_stays() {
        let agents = [
            agent("scene", true, Some("scene")),
            agent("fish", false, None),
        ];
        assert_eq!(
            agents_heading(&agents),
            "Also stops and removes 2 agents it started: scene, fish"
        );
        assert_eq!(
            agent_detail(&agents[0]),
            "working; worktree removed, branch scene kept: it has commits not on its base"
        );
        assert_eq!(
            agent_detail(&agents[1]),
            "idle; worktree and branch removed"
        );
        let mut shared = agent("helper", false, None);
        shared.worktree = None;
        assert_eq!(agent_detail(&shared), "idle; archived");
        assert_eq!(kept_toast(&[]), None);
        assert_eq!(
            kept_toast(&["scene".into()]).unwrap(),
            "Kept branch scene: it has commits not on its base."
        );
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
        assert_eq!(
            changed_line(&paths(&["a.rs"]), 1),
            "1 file changed since this prompt: a.rs."
        );
        assert_eq!(
            changed_line(&paths(&["a.rs", "b.rs", "c.rs", "d.rs"]), 6),
            "6 files changed since this prompt: a.rs, b.rs, c.rs and 3 more."
        );
    }

    #[test]
    fn the_list_starts_at_the_prompt_asked_for() {
        let prompts: Vec<Prompt> = (1..=3).map(prompt).collect();
        assert_eq!(start_at(&prompts, &prompts[0].id), 0);
        assert_eq!(start_at(&prompts, &prompt(9).id), 2);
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
