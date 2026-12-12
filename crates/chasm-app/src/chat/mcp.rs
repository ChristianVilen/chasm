//! Run-scoped MCP controls beside the composer.
use super::{ChatView, Mode, heartbeats::button};
use crate::style::{self, Typed as _};
use chasm_model::{Harness, RunSeq, RunState};
use chasm_protocol::{BrowserAuth, FetchBody, FetchId, FetchReq, McpKey, McpStatus};
use gpui::{AnyElement, Context, Task, anchored, deferred, div, prelude::*};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Panel {
    run: Option<RunSeq>,
    open: bool,
    hovered: bool,
    pending: Option<FetchId>,
    signing_in: bool,
    waiting: Option<(McpKey, Instant)>,
    callback_expected: bool,
    error: Option<&'static str>,
    poll: Option<Task<()>>,
    attempts: usize,
}

impl ChatView {
    pub(super) fn sync_mcp(&mut self, cx: &mut Context<Self>) {
        let run = self
            .live_ref(cx)
            .and_then(|l| {
                let RunState::Running { run } = l.state.run else {
                    return None;
                };
                match self.facts.as_ref()?.harness {
                    Harness::Claude => Some(run),
                    Harness::Codex if l.state.ready_session(run).is_some() => Some(run),
                    _ => None,
                }
            })
            .filter(|_| self.mode == Mode::Active);
        if run != self.mcp.run {
            self.mcp = Panel {
                run,
                ..Default::default()
            };
            if run.is_some() {
                self.mcp_request(None, None, cx);
            }
            return;
        }
        if self.live_ref(cx).is_none_or(|live| live.mcp.is_empty()) {
            self.mcp.open = false;
        }
        if let Some((key, _)) = &self.mcp.waiting
            && let Some(live) = self.live_ref(cx)
        {
            let row = live.mcp.iter().find(|r| &r.key == key);
            if row.is_none_or(|r| {
                r.sign_in_failed
                    || matches!(
                        r.status,
                        McpStatus::Connected | McpStatus::Disabled | McpStatus::Failed
                    )
            }) {
                self.mcp.waiting = None;
            }
        }
        self.mcp_poll(cx);
    }

    fn mcp_poll(&mut self, cx: &mut Context<Self>) {
        if self.mcp.run.is_none() || self.mcp.pending.is_some() || self.mcp.poll.is_some() {
            return;
        }
        let waiting = self.mcp.waiting.is_some();
        let connecting = self.live_ref(cx).is_some_and(|l| {
            l.mcp.is_empty() || l.mcp.iter().any(|r| r.status == McpStatus::Connecting)
        });
        if !waiting
            && !self.mcp.open
            && (self.mcp.attempts >= 8 || (!connecting && self.mcp.attempts >= 2))
        {
            return;
        }
        let seconds = if waiting || self.mcp.attempts < 2 {
            2
        } else {
            5
        };
        self.mcp.poll = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(seconds))
                .await;
            this.update(cx, |chat, cx| {
                chat.mcp.poll = None;
                if chat
                    .mcp
                    .waiting
                    .as_ref()
                    .is_some_and(|(_, start)| start.elapsed() >= Duration::from_secs(300))
                {
                    chat.mcp.waiting = None;
                    chat.mcp.error = Some("Sign-in timed out. Try again.");
                }
                chat.mcp_request(None, None, cx);
            })
            .ok();
        }));
    }

    fn mcp_request(
        &mut self,
        sign_in: Option<McpKey>,
        callback: Option<BrowserAuth>,
        cx: &mut Context<Self>,
    ) {
        let Some(run) = self.mcp.run else { return };
        if self.mcp.pending.is_some() && (sign_in.is_none() || self.mcp.signing_in) {
            return;
        }
        self.mcp.poll = None;
        let manual = callback.is_some();
        self.mcp.signing_in = sign_in.is_some();
        if self.mcp.signing_in {
            self.mcp.waiting = None;
            self.mcp.callback_expected = false;
            self.mcp.error = None;
        }
        let req = FetchReq::Mcp {
            session: self.session,
            run,
            sign_in: sign_in.clone(),
            callback,
        };
        let me = cx.weak_entity();
        self.mcp.pending = Some(self.hub.update(cx, |hub, _| {
            hub.fetch_then(req, me, move |chat, id, body, cx| {
                if chat.mcp.pending != Some(id) || chat.mcp.run != Some(run) {
                    return;
                }
                chat.mcp.pending = None;
                chat.mcp.signing_in = false;
                chat.mcp.attempts += 1;
                if let Some(key) = sign_in {
                    match body {
                        Ok(FetchBody::Mcp {
                            browser,
                            callback_expected,
                        }) => {
                            chat.mcp.attempts = 0;
                            if !manual
                                && chat.mcp.open
                                && chat.mode == Mode::Active
                                && let Some(url) = browser
                            {
                                if url_handoff(&url, cx) {
                                    chat.mcp.waiting = Some((key, Instant::now()));
                                    chat.mcp.callback_expected = callback_expected;
                                } else {
                                    chat.mcp.error = Some("Couldn’t open sign-in. Try again.");
                                }
                            }
                        }
                        _ => {
                            chat.mcp.error = Some("Sign-in failed. Try again.");
                        }
                    }
                } else if body.is_err() && chat.mcp.open {
                    chat.mcp.error = Some("Couldn’t refresh MCP servers.");
                } else if chat.mcp.error == Some("Couldn’t refresh MCP servers.") {
                    chat.mcp.error = None;
                }
                chat.sync_mcp(cx);
                cx.notify();
            })
        }));
        cx.notify();
    }

    pub(super) fn mcp_indicator(&self, cx: &Context<Self>) -> Option<AnyElement> {
        self.mcp.run?;
        let rows = &self.live_ref(cx)?.mcp;
        if rows.is_empty() {
            return None;
        }
        let attention = rows
            .iter()
            .any(|r| matches!(r.status, McpStatus::NeedsSignIn | McpStatus::Failed));
        let mark = div()
            .id("mcp-indicator")
            .flex_none()
            .relative()
            .flex()
            .items_center()
            .rounded(style::radius::R4)
            .px(style::space::S4)
            .h(style::height::H22)
            .ty(style::ty::LABEL)
            .text_color(if attention {
                style::wait()
            } else {
                style::muted()
            })
            .cursor_pointer()
            .hover(|s| s.bg(style::hover()))
            .child("MCP")
            .on_hover(cx.listener(|this, hover, _, _| this.mcp.hovered = *hover))
            .on_click(cx.listener(|this, _, _, cx| {
                this.mcp.open = !this.mcp.open;
                if this.mcp.open {
                    this.mcp_request(None, None, cx);
                }
                cx.notify();
            }));
        if !self.mcp.open {
            return Some(mark.into_any_element());
        }
        let mut items = Vec::new();
        for (i, row) in rows.iter().enumerate() {
            let waiting = self
                .mcp
                .waiting
                .as_ref()
                .is_some_and(|(key, _)| key == &row.key);
            let (label, tone) = match row.status {
                McpStatus::Connected => ("Connected", style::muted()),
                McpStatus::Disabled => ("Disabled", style::faint()),
                McpStatus::Connecting => ("Connecting…", style::muted()),
                McpStatus::Failed => ("Failed", style::fail()),
                McpStatus::NeedsSignIn if row.sign_in_failed => ("Sign-in failed", style::fail()),
                McpStatus::NeedsSignIn if waiting => ("Waiting for sign-in…", style::wait()),
                McpStatus::NeedsSignIn => ("Needs sign-in", style::wait()),
                McpStatus::Unknown => ("Unknown", style::faint()),
            };
            let name = match &row.key.environment {
                Some(env) => format!("{} · {env}", row.key.name),
                None => row.key.name.clone(),
            };
            let key = row.key.clone();
            let sign =
                row.status == McpStatus::NeedsSignIn && row.can_sign_in && !self.mcp.signing_in;
            let mut item = div()
                .flex()
                .flex_col()
                .gap(style::space::S4)
                .py(style::space::S6)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(style::space::S8)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .ty(style::ty::LABEL)
                                .text_color(style::text())
                                .child(name),
                        )
                        .child(div().flex_none().text_color(tone).child(label))
                        .when(sign, |d| {
                            d.child(
                                button(("mcp-login", i), if waiting { "Retry" } else { "Sign in" })
                                    .on_click(cx.listener(move |chat, _, _, cx| {
                                        chat.mcp_request(Some(key.clone()), None, cx)
                                    })),
                            )
                        }),
                );
            if waiting && self.mcp.callback_expected && self.harness() == Harness::Claude {
                let key = row.key.clone();
                item = item.child(div().flex().child(
                    button(("mcp-callback", i), "Paste callback URL").on_click(cx.listener(
                        move |chat, _, _, cx| {
                            let url = cx
                                .read_from_clipboard()
                                .and_then(|c| c.text())
                                .and_then(|s| BrowserAuth::try_from(s.trim().to_owned()).ok())
                                .filter(BrowserAuth::is_callback);
                            if let Some(url) = url {
                                chat.mcp_request(Some(key.clone()), Some(url), cx);
                            } else {
                                chat.mcp.error =
                                    Some("Copy the full localhost callback URL first.");
                                cx.notify();
                            }
                        },
                    )),
                ));
            }
            items.push(item);
        }
        let panel =
            chasm_ui::menu::panel(&chasm_ui::theme::Palette::dark())
                .id("mcp-panel")
                .w(style::r(360.))
                .max_h(style::r(340.))
                .p(style::space::S10)
                .ty(style::ty::CAPTION)
                .on_mouse_down_out(cx.listener(|chat, _, _, cx| {
                    if !chat.mcp.hovered {
                        chat.mcp.open = false;
                        cx.notify();
                    }
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_color(style::text2())
                        .child(if self.mcp.signing_in {
                            "Signing in…"
                        } else {
                            "MCP servers"
                        })
                        .child(button("mcp-refresh", "Refresh").on_click(
                            cx.listener(|chat, _, _, cx| chat.mcp_request(None, None, cx)),
                        )),
                )
                .child(chasm_ui::scroll_edges::shaded(
                    div()
                        .id("mcp-rows")
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .overflow_y_scroll()
                        .children(items),
                ))
                .children(
                    self.mcp
                        .error
                        .map(|s| div().text_color(style::fail()).child(s)),
                );
        Some(
            div()
                .flex_none()
                .relative()
                .child(mark)
                .child(
                    div().absolute().top_0().right_0().child(
                        deferred(
                            anchored()
                                .anchor(gpui::Anchor::BottomRight)
                                .snap_to_window_with_margin(chasm_ui::menu::WINDOW_MARGIN)
                                .child(panel),
                        )
                        .with_priority(1),
                    ),
                )
                .into_any_element(),
        )
    }
}

/// Dev control records ordinary links, including their query strings.
/// Authorization URLs must never enter that record.
pub(crate) fn url_handoff(url: &BrowserAuth, _cx: &gpui::App) -> bool {
    let simulate = cfg!(test) || crate::dev_control::enabled();
    #[cfg(target_os = "macos")]
    {
        // GPUI logs the full input if Foundation rejects the URL.
        use objc2_app_kit::NSWorkspace;
        use objc2_foundation::{NSString, NSURL};
        NSURL::URLWithString(&NSString::from_str(url.as_str()))
            .is_some_and(|url| simulate || NSWorkspace::sharedWorkspace().openURL(&url))
    }
    #[cfg(not(target_os = "macos"))]
    {
        if !simulate {
            _cx.open_url(url.as_str());
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::tests::{asked, facts, running_live};

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn mcp_foundation_rejects_malformed_authority_privately(cx: &mut gpui::TestAppContext) {
        let url = BrowserAuth::try_from("https://foo{bar}/?secret=fixture".to_owned()).unwrap();
        cx.update(|cx| assert!(!url_handoff(&url, cx)));
    }

    fn mount(
        cx: &mut gpui::TestAppContext,
        empty: bool,
    ) -> (gpui::Entity<ChatView>, &mut gpui::VisualTestContext) {
        let mut live = running_live();
        live.state.run = RunState::Running { run: RunSeq(1) };
        if !empty {
            live.mcp.push(chasm_protocol::McpServer {
                key: McpKey {
                    name: "docs".into(),
                    environment: None,
                },
                status: McpStatus::NeedsSignIn,
                can_sign_in: true,
                sign_in_failed: false,
            });
        }
        let (chat, cx) = asked(cx, live);
        chat.update(cx, |chat, cx| {
            chat.facts = Some(facts(Harness::Claude, String::new()));
            chat.sync_mcp(cx);
            chat.mcp.open = true;
        });
        (chat, cx)
    }
    #[gpui::test]
    fn mcp_login_during_refresh(cx: &mut gpui::TestAppContext) {
        let (chat, cx) = mount(cx, false);
        chat.update(cx, |chat, cx| {
            let refresh = chat.mcp.pending.unwrap();
            let key = chat.live_ref(cx).unwrap().mcp[0].key.clone();
            chat.mcp_request(Some(key), None, cx);
            assert_ne!(chat.mcp.pending, Some(refresh));
        });
    }
    #[gpui::test]
    fn mcp_empty_discovery(cx: &mut gpui::TestAppContext) {
        let (chat, cx) = mount(cx, true);
        chat.update(cx, |chat, cx| {
            chat.mcp.pending = None;
            chat.mcp.attempts = 2;
            chat.sync_mcp(cx);
            assert!(!chat.mcp.open && chat.mcp.poll.is_some());
        });
    }
    #[gpui::test]
    fn mcp_rejected_callback(cx: &mut gpui::TestAppContext) {
        let (chat, cx) = mount(cx, false);
        let (hub, id) = chat.update(cx, |chat, cx| {
            chat.mcp.pending = None;
            let key = chat.live_ref(cx).unwrap().mcp[0].key.clone();
            chat.mcp.waiting = Some((key.clone(), Instant::now()));
            chat.mcp_request(
                Some(key),
                Some(BrowserAuth::try_from("http://localhost/?code=fixture".to_owned()).unwrap()),
                cx,
            );
            (chat.hub.clone(), chat.mcp.pending.unwrap())
        });
        hub.update(cx, |hub, cx| {
            hub.answer(id, Err(chasm_protocol::FetchError::NotFound {}), cx)
        });
        cx.run_until_parked();
        chat.update(cx, |chat, _| assert!(chat.mcp.waiting.is_none()));
    }
    #[gpui::test]
    fn mcp_browser_without_callback(cx: &mut gpui::TestAppContext) {
        let (chat, cx) = mount(cx, false);
        let (hub, id) = chat.update(cx, |chat, cx| {
            let key = chat.live_ref(cx).unwrap().mcp[0].key.clone();
            chat.mcp_request(Some(key), None, cx);
            (chat.hub.clone(), chat.mcp.pending.unwrap())
        });
        hub.update(cx, |hub, cx| {
            hub.answer(
                id,
                Ok(FetchBody::Mcp {
                    browser: Some(
                        BrowserAuth::try_from("https://example.invalid/".to_owned()).unwrap(),
                    ),
                    callback_expected: false,
                }),
                cx,
            )
        });
        cx.run_until_parked();
        chat.update(cx, |chat, _| {
            assert!(chat.mcp.waiting.is_some() && !chat.mcp.callback_expected)
        });
    }

    #[gpui::test]
    fn mcp_silent_login(cx: &mut gpui::TestAppContext) {
        let (chat, cx) = mount(cx, false);
        let (hub, id) = chat.update(cx, |chat, cx| {
            chat.mcp.pending = None;
            let key = chat.live_ref(cx).unwrap().mcp[0].key.clone();
            chat.mcp_request(Some(key), None, cx);
            (chat.hub.clone(), chat.mcp.pending.unwrap())
        });
        hub.update(cx, |hub, cx| {
            hub.answer(
                id,
                Ok(FetchBody::Mcp {
                    browser: None,
                    callback_expected: false,
                }),
                cx,
            )
        });
        cx.run_until_parked();
        chat.update(cx, |chat, _| assert!(chat.mcp.waiting.is_none()));
    }
}
