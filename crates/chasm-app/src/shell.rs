//! The main window: connection banner, sidebar and the selected session's
//! pane.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use chasm_client::{ConnState, Incompatible, View};
use chasm_model::SessionId;
use chasm_protocol::{DaemonPhase, Refusal, Topic};
use gpui::{
    AnyElement, ClickEvent, Context, Div, Entity, FontWeight, Render, SharedString, Task, Window,
    div, prelude::*, px,
};

use crate::sidebar::{self, SidebarModel};
use crate::style;
use crate::sync::ui_state::UiState;
use crate::sync::{Lease, SyncHub};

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
}

impl Shell {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let hub = SyncHub::global(cx);
        let (index, workspace) = hub.update(cx, |hub, cx| {
            (
                hub.acquire(Topic::Index {}, cx),
                hub.acquire(Topic::Workspace {}, cx),
            )
        });
        cx.observe(&hub, |_, _, cx| cx.notify()).detach();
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

    fn banner(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let state = self.hub.read(cx).state();
        let (tone, message, retry) = match state.conn() {
            ConnState::Ready if state.daemon_ready() => return None,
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
        Some(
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
            .bg(style::panel());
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
        let mut facts = vec![("session", id.to_string())];
        if let Some(a) = agent {
            facts.push(("cwd", sidebar::tilde(&a.cwd)));
            if let chasm_protocol::SessionStatus::Failed { message } = &a.status {
                facts.push(("error", message.clone()));
            }
            if let Some(request) = &a.open_request {
                facts.push(("request", request.clone()));
            }
        }
        let body = div()
            .flex_1()
            .p_4()
            .flex()
            .flex_col()
            .gap_2()
            .children(facts.into_iter().map(|(k, v)| {
                div()
                    .flex()
                    .gap_3()
                    .text_size(px(12.))
                    .child(
                        div()
                            .w(px(64.))
                            .flex_none()
                            .text_color(style::faint())
                            .child(k),
                    )
                    .child(
                        div()
                            .font_family(style::MONO)
                            .text_color(style::text2())
                            .child(SharedString::from(v)),
                    )
            }))
            .child(
                div()
                    .mt_4()
                    .text_size(px(12.))
                    .text_color(style::faint())
                    .child("The conversation will show here."),
            );
        pane.child(header).child(body)
    }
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
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let sidebar = sidebar::render(&self.model, self.loaded, self.selected, move |id, _, cx| {
            let _ = this.update(cx, |this, cx| this.select(id, cx));
        });
        div()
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
    }
}
