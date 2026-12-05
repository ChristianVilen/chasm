//! The main window: connection banner, sidebar and the selected session's
//! pane.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use chasm_client::{ConnState, Incompatible, View};
use chasm_model::{ActionId, SessionId};
use chasm_protocol::{ActResult, Action, Created, DaemonPhase, Refusal, Topic};
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, Entity, FocusHandle, FontWeight, KeyBinding, Render,
    SharedString, Subscription, Task, Window, actions, div, prelude::*, px,
};

use crate::actions::Actions;
use crate::actions::draft::describe;
use crate::chat::ChatView;
use crate::new_worktree::{NewWorktree, SheetEvent};
use crate::sidebar::{self, SidebarModel};
use crate::style;
use crate::sync::ui_state::UiState;
use crate::sync::{Acked, Lease, SyncHub};

actions!(shell, [NewAgent, NewWorktreeAgent, Quit]);

/// Binds the window's keys. ⌃T and ⌃N reach the shell from the composer
/// too, over the editor's own uses of them.
pub fn init(cx: &mut App) {
    for ctx in [Some("Shell"), Some("Composer > Editor")] {
        cx.bind_keys([
            KeyBinding::new("ctrl-t", NewAgent, ctx),
            KeyBinding::new("cmd-t", NewAgent, ctx),
            KeyBinding::new("ctrl-n", NewWorktreeAgent, ctx),
            KeyBinding::new("cmd-n", NewWorktreeAgent, ctx),
        ]);
    }
    cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
}

/// How long a selection waits before it is stored, so quick moves store
/// once.
const SAVE_DELAY: Duration = Duration::from_millis(300);

pub struct Shell {
    hub: Entity<SyncHub>,
    index: Lease,
    workspace: Lease,
    model: SidebarModel,
    /// The `Index` view arrived at least once.
    loaded: bool,
    selected: Option<SessionId>,
    /// The stored UI state was read, or the user changed it first.
    restored: bool,
    save: Option<Task<()>>,
    /// Session cwds resolved as chasmd resolves them.
    canonical: HashMap<String, PathBuf>,
    /// The selected session's conversation.
    chat: Option<Entity<ChatView>>,
    focus: FocusHandle,
    /// A `NewSession` whose session is selected once created.
    new_agent: Option<ActionId>,
    /// A worktree still being created after its sheet was dismissed.
    creating: Option<ActionId>,
    /// Why the last new agent wasn't created.
    notice: Option<String>,
    sheet: Option<(Entity<NewWorktree>, Subscription)>,
}

impl Shell {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hub = SyncHub::global(cx);
        cx.subscribe(&hub, |this: &mut Self, _, acked: &Acked, cx| {
            this.acked(acked, cx)
        })
        .detach();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let (index, workspace) = hub.update(cx, |hub, cx| {
            (
                hub.acquire(Topic::Index {}, cx),
                hub.acquire(Topic::Workspace {}, cx),
            )
        });
        cx.observe(&hub, |_, _, cx| cx.notify()).detach();
        cx.observe(&Actions::global(cx), |_, _, cx| cx.notify())
            .detach();
        cx.observe(index.cell(), |this, _, cx| this.index_changed(cx))
            .detach();
        cx.observe(workspace.cell(), |this, _, cx| this.workspace_changed(cx))
            .detach();
        let mut shell = Self {
            hub,
            index,
            workspace,
            model: SidebarModel::default(),
            loaded: false,
            selected: None,
            restored: false,
            save: None,
            canonical: HashMap::new(),
            chat: None,
            focus,
            new_agent: None,
            creating: None,
            notice: None,
            sheet: None,
        };
        // A topic another view holds or that lingers already has its view.
        shell.index_changed(cx);
        shell.workspace_changed(cx);
        shell
    }

    fn index_changed(&mut self, cx: &mut Context<Self>) {
        let hub = self.hub.read(cx);
        if let Some((View::Index(rows), _)) = hub.view(&self.index) {
            let mut cache = std::mem::take(&mut self.canonical);
            let mut resolved = HashMap::new();
            self.model = SidebarModel::build(rows.values(), |cwd| {
                if let Some(path) = resolved.get(cwd) {
                    return PathBuf::clone(path);
                }
                let path = match cache.remove(cwd) {
                    Some(path) => path,
                    None => match std::fs::canonicalize(cwd) {
                        Ok(path) => path,
                        // Unresolved paths are tried again next time.
                        Err(_) => return cwd.into(),
                    },
                };
                resolved.insert(cwd.to_owned(), path.clone());
                path
            });
            // Only the cwds still in the index stay cached.
            self.canonical = resolved;
            self.loaded = true;
        }
        cx.notify();
    }

    fn workspace_changed(&mut self, cx: &mut Context<Self>) {
        if self.restored {
            return;
        }
        let hub = self.hub.read(cx);
        if let Some((View::Workspace(blob), true)) = hub.view(&self.workspace) {
            let state = blob.as_deref().map(UiState::parse).unwrap_or_default();
            self.selected = state.selected;
            self.restored = true;
            cx.notify();
        }
    }

    fn select(&mut self, id: SessionId, cx: &mut Context<Self>) {
        if self.selected == Some(id) {
            return;
        }
        // The draft left behind is saved now.
        if let Some(old) = self.selected {
            Actions::global(cx).update(cx, |a, cx| a.flush(old, cx));
        }
        self.selected = Some(id);
        // A selection made before the stored one arrived wins over it.
        self.restored = true;
        let blob = UiState { selected: Some(id) }.to_blob();
        self.save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            let _ = this.update(cx, |this, cx| {
                this.hub.update(cx, |hub, _| hub.store_ui_state(blob));
            });
        }));
        cx.notify();
    }

    /// Starts an agent where the selected one works.
    fn new_agent(&mut self, cx: &mut Context<Self>) {
        if !self.hub.read(cx).state().can_act() || self.new_agent.is_some() || self.sheet.is_some()
        {
            return;
        }
        let Some(target) = self.model.new_agent_target(self.selected) else {
            self.notice = Some("No project to start an agent in.".into());
            cx.notify();
            return;
        };
        let action = Action::NewSession {
            cwd: target.cwd,
            project: target.project,
        };
        self.notice = None;
        self.new_agent = Some(self.hub.update(cx, |hub, _| hub.act(action)));
        cx.notify();
    }

    fn new_worktree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sheet.is_some() || !self.hub.read(cx).state().can_act() {
            return;
        }
        let Some(project) = self.model.new_worktree_project(self.selected) else {
            self.notice = Some("No project to create a worktree in.".into());
            cx.notify();
            return;
        };
        let (id, name) = (project.id.clone(), project.name.clone());
        let sheet = cx.new(|cx| NewWorktree::new(id, name, window, cx));
        let subscription = cx.subscribe_in(&sheet, window, |this, _, event, window, cx| {
            match event {
                SheetEvent::Created(session) => this.select(*session, cx),
                SheetEvent::DismissedCreating(id) => this.creating = Some(*id),
                SheetEvent::Dismissed => {}
            }
            this.sheet = None;
            // A new chat view takes focus itself.
            let chat = this.chat.as_ref().map(|c| c.read(cx));
            match chat {
                Some(chat) if this.selected == Some(chat.session()) => {
                    let handle = chat.composer_focus(cx);
                    window.focus(&handle, cx);
                }
                Some(_) => {}
                None => window.focus(&this.focus, cx),
            }
            cx.notify();
        });
        self.sheet = Some((sheet, subscription));
        cx.notify();
    }

    fn acked(&mut self, acked: &Acked, cx: &mut Context<Self>) {
        if self.creating == Some(acked.id) {
            self.creating = None;
            if let ActResult::Rejected { reason } = &acked.result {
                self.notice = Some(format!("No new worktree: {}", describe(reason)));
                cx.notify();
            }
            return;
        }
        if self.new_agent != Some(acked.id) {
            return;
        }
        self.new_agent = None;
        match &acked.result {
            ActResult::Done {
                created: Some(Created::Session { session }),
                ..
            } => self.select(*session, cx),
            ActResult::Done { .. } => {}
            ActResult::Rejected { reason } => {
                self.notice = Some(format!("No new agent: {}", describe(reason)));
            }
        }
        cx.notify();
    }

    fn banner(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let held = Actions::global(cx).read(cx).close_held().map(str::to_owned);
        if held.is_none()
            && let Some(notice) = &self.notice
        {
            return Some(
                strip(style::fail(), notice.clone(), None)
                    .child(button("dismiss-notice", "Dismiss").on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.notice = None;
                            cx.notify();
                        },
                    )))
                    .into_any_element(),
            );
        }
        let state = self.hub.read(cx).state();
        let (tone, message, retry) = match state.conn() {
            ConnState::Ready if state.daemon_ready() => {
                return held.map(|held| strip(style::wait(), held, None).into_any_element());
            }
            ConnState::Ready => {
                let progress = match &self.model.daemon {
                    Some(DaemonPhase::Recovering { done, total }) if *total > 0 => {
                        format!(" ({done}/{total})")
                    }
                    _ => String::new(),
                };
                (
                    style::wait(),
                    format!("chasmd is recovering sessions{progress}. Read-only until it is done."),
                    false,
                )
            }
            ConnState::Incompatible(Incompatible::Refused(Refusal::UiLocked {})) => (
                style::wait(),
                "Another Chasm window is connected to this channel.".to_owned(),
                true,
            ),
            ConnState::Incompatible(reason) => (
                style::fail(),
                format!("chasmd refused this app: {reason:?}"),
                true,
            ),
            ConnState::Synchronizing => (style::muted(), "Syncing with chasmd…".to_owned(), false),
            _ if !state.welcomed() && state.error().is_none() => {
                (style::muted(), "Connecting to chasmd…".to_owned(), false)
            }
            _ if state.welcomed() => (
                style::wait(),
                "Lost connection to chasmd. Reconnecting; read-only until it is back.".to_owned(),
                state.error().is_some(),
            ),
            _ => (
                style::fail(),
                "Cannot connect to chasmd. Retrying.".to_owned(),
                true,
            ),
        };
        let detail = state.error().map(|e| SharedString::from(e.to_owned()));
        // The held close's notice keeps the connection's Retry, which a
        // save may need first.
        let (tone, message) = match held {
            Some(held) => (style::wait(), held),
            None => (tone, message),
        };
        Some(
            strip(tone, message, detail)
                .children(retry.then(|| {
                    button("retry", "Retry").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.hub.update(cx, |hub, cx| hub.retry(cx))
                    }))
                }))
                .into_any_element(),
        )
    }

    fn pane(&self, cx: &Context<Self>) -> Div {
        let pane = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(style::bg());
        let Some(id) = self.selected else {
            return pane.items_center().justify_center().child(
                div()
                    .text_size(px(13.))
                    .text_color(style::faint())
                    .child("Select an agent"),
            );
        };
        let can_act = self.hub.read(cx).state().can_act();
        let agent = self.model.agent(id);
        let (tag, color) = match agent {
            Some(a) => sidebar::status_tag(&a.status),
            None => ("not live", style::faint()),
        };
        let title = agent.map_or_else(
            || format!("Session {}", sidebar::model::short_id(id)),
            |a| a.title.clone(),
        );
        let header = div()
            .flex_none()
            .h(px(44.))
            .px_4()
            .flex()
            .items_center()
            .gap_3()
            .border_b_1()
            .border_color(style::border())
            .child(sidebar::status_dot(color, false))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(14.))
                    .text_color(style::text())
                    .child(title),
            )
            .child(div().text_size(px(12.)).text_color(color).child(tag))
            .child(div().flex_1())
            .children((!can_act).then(|| {
                div()
                    .px(px(7.))
                    .rounded(px(9.))
                    .border_1()
                    .border_color(style::edge())
                    .text_size(px(10.5))
                    .text_color(style::muted())
                    .child("read-only")
            }));
        let body = match &self.chat {
            Some(chat) => chat.clone().into_any_element(),
            None => div().flex_1().into_any_element(),
        };
        pane.child(header).child(body)
    }
}

/// A line across the window's top, about the connection or a failure.
fn strip(tone: gpui::Rgba, message: String, detail: Option<SharedString>) -> gpui::Stateful<Div> {
    div()
        .id("banner")
        .flex_none()
        .flex()
        .items_start()
        .gap_3()
        .px_4()
        .py_2()
        .bg(style::panel2())
        .border_b_1()
        .border_color(style::border())
        .child(div().mt(px(5.)).child(sidebar::status_dot(tone, false)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(style::text())
                        .child(message),
                )
                .children(detail.map(|d| {
                    div()
                        .id("banner-detail")
                        .max_h(px(160.))
                        .overflow_y_scroll()
                        .text_size(px(11.))
                        .font_family(style::MONO)
                        .text_color(style::muted())
                        .child(d)
                })),
        )
}

fn button(id: &'static str, label: &'static str) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .px(px(10.))
        .py(px(3.))
        .rounded(px(6.))
        .border_1()
        .border_color(style::edge())
        .text_size(px(12.))
        .text_color(style::text())
        .cursor_pointer()
        .hover(|s| s.bg(style::hover()))
        .child(label)
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.chat.as_ref().map(|c| c.read(cx).session()) != self.selected {
            self.chat = self
                .selected
                .map(|id| cx.new(|cx| ChatView::new(id, window, cx)));
        }
        let this = cx.entity().downgrade();
        let sidebar = sidebar::render(&self.model, self.loaded, self.selected, move |id, _, cx| {
            let _ = this.update(cx, |this, cx| this.select(id, cx));
        });
        div()
            .key_context("Shell")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &NewAgent, _, cx| this.new_agent(cx)))
            .on_action(
                cx.listener(|this, _: &NewWorktreeAgent, window, cx| this.new_worktree(window, cx)),
            )
            .on_action(|_: &Quit, window, cx| {
                if Actions::window_should_close(window, cx) {
                    window.remove_window();
                }
            })
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(style::bg())
            .text_color(style::text())
            .children(self.banner(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(sidebar)
                    .child(self.pane(cx)),
            )
            .children(self.sheet.as_ref().map(|(sheet, _)| sheet.clone()))
    }
}
