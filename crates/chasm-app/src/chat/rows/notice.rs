use super::*;

impl ChatView {
    /// The notice that a conversation was rewound, with its Undo.
    pub(in crate::chat::rows) fn render_rewound(
        &self,
        item: &Item,
        notice: &Notice,
        rewind: chasm_model::ActionId,
        rules: &[PermissionRule],
        ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Only the chat that takes input undoes; another keeps the
        // button's room, so its rows are as tall whichever pane has
        // focus.
        let active = self.mode == crate::chat::Mode::Active;
        let undo = self.undoable(&item.id, cx).then(|| {
            let (session, rewind) = (self.session, rewind);
            let button = ui::text_button("undo-rewind", "Undo", true);
            if !active {
                return button.invisible().into_any_element();
            }
            button
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.actions.update(cx, |a, cx| {
                        a.act(
                            crate::actions::Busy::Rewind(session),
                            chasm_protocol::Action::UndoRewind { session, rewind },
                            cx,
                        )
                    });
                }))
                .into_any_element()
        });
        notice_with_rules(notice, undo, self.select_at(ix, 0), rules)
    }

    /// The notice that a conversation was handed over, linking the one it came from.
    pub(in crate::chat::rows) fn render_handed_over(
        &self,
        notice: &Notice,
        from: chasm_model::SessionId,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = ui::text_button("handed-over-from", "Open", true)
            .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                cx.emit(crate::chat::ShowSession(from));
            }))
            .into_any_element();
        notice_row(notice, Some(open), self.select_at(ix, 0))
    }

    /// The rule heading a side chat: "Context from" its parent, whose name
    /// shows the parent, over what its start left out.
    pub(in crate::chat::rows) fn render_side_chat(
        &self,
        from: chasm_model::SessionId,
        title: Option<&str>,
        mid_turn: bool,
        no_reply: bool,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let parent = ui::text_button(
            "side-chat-parent",
            title.map_or_else(|| "another session".to_owned(), |t| format!("“{t}”")),
            true,
        )
        .debug_selector(|| "side-chat-parent".to_owned())
        .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
            cx.emit(crate::chat::ShowSession(from));
        }))
        .into_any_element();
        let glyph = icon(Icon::Messages, style::icon::I12)
            .text_color(style::faint())
            .into_any_element();
        let rule = divider(
            "Context from".to_owned(),
            style::faint(),
            Some(glyph),
            Some(parent),
            self.select_at(ix, 0),
            None,
            false,
        );
        // With no finished reply there is no conversation to continue,
        // but the agent still got a digest of what the parent had done.
        let note = match (no_reply, mid_turn) {
            (true, true) => Some(
                "It had no finished reply and its turn was running: this chat got a summary of it so far instead of its conversation",
            ),
            (true, false) => Some(
                "It had no finished reply: this chat got a summary of its activity instead of its conversation",
            ),
            (false, true) => Some("Its turn was running: this chat got a summary of it so far"),
            (false, false) => None,
        };
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(style::space::S4)
            .child(div().w_full().child(rule))
            .children(note.map(|note| {
                div()
                    .ty(style::ty::CAPTION)
                    .text_color(style::faint())
                    .child(plain(note.to_owned()).selectable(Some(self.select_at(ix, 1))))
            }))
            .into_any_element()
    }

    /// The notice that something was published, linking to it.
    pub(in crate::chat::rows) fn render_published(
        &self,
        notice: &Notice,
        url: &str,
        ix: usize,
    ) -> AnyElement {
        let url = url.to_owned();
        let link = ui::text_button("published-open", "Open", true)
            .on_click(move |_: &ClickEvent, _, cx| crate::dev_control::open_url(&url, cx))
            .into_any_element();
        notice_row(notice, Some(link), self.select_at(ix, 0))
    }

    /// A note with details to show on request.
    pub(in crate::chat::rows) fn render_note(
        &mut self,
        key: &RowKey,
        notice: &Notice,
        detail: &str,
        open: bool,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = if open { "Hide" } else { "Details" };
        let button = ui::text_button("note-details", label, true)
            .on_click(cx.listener(toggle(key)))
            .into_any_element();
        let row = notice_row(notice, Some(button), self.select_at(ix, 0));
        if !open {
            return row;
        }
        let scroll = (self.wells.entry((key.clone(), Well::Detail)))
            .or_default()
            .clone();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(row)
            .child(
                div()
                    .id("note-detail")
                    .max_h(px(240.))
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .px(style::space::S10)
                    .py(style::space::S8)
                    .rounded(style::radius::R8)
                    .border_1()
                    .border_color(style::border())
                    .bg(style::panel())
                    .ty(style::ty::CAPTION.mono())
                    .text_color(style::muted())
                    .child(plain(detail.to_owned()).selectable(Some(self.select_at(ix, 1))))
                    .child(
                        chasm_ui::scroll_edges::scroll_edges("chat-rows-detail-edges", &scroll)
                            .rounded(style::radius::R8),
                    ),
            )
            .into_any_element()
    }

    /// An event the harness sent that Chasm doesn't recognize.
    pub(in crate::chat::rows) fn render_raw(&self, preview: &str, ix: usize) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .border_1()
            .border_dashed()
            .border_color(style::edge())
            .rounded(style::radius::R8)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(style::r(28.))
                    .px(style::r(10.))
                    .ty(style::ty::LABEL)
                    .text_color(style::muted())
                    .child("Unrecognized event"),
            )
            .child(
                pre(last_lines(preview, 12).1, self.select_at(ix, 0))
                    .pl(style::r(10.))
                    .pb(style::r(9.))
                    .text_color(style::faint()),
            )
            .into_any_element()
    }

    /// The turn the harness refused to start because it is signed out:
    /// Sign in, which runs the harness's own sign-in, and Try again once
    /// it is.
    pub(in crate::chat::rows) fn signed_out(
        &self,
        notice: &chasm_model::ItemId,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let harness = self.harness();
        let can_act = self.mode == crate::chat::Mode::Active && self.hub.read(cx).state().can_act();
        let retry = self.retry_prompt(notice, cx).filter(|_| can_act);
        // Once chasmd finds it signed in, Try again is what's left to do.
        let signed_in = self.facts.as_ref().is_some_and(|f| {
            !matches!(
                f.availability(harness),
                chasm_protocol::Availability::SignedOut { .. }
            )
        });
        // Shown, as Try again is, in a chat that can't act on it too: the
        // notice is as tall whichever pane has focus.
        let sign_in = self.sign_in_button(
            "sign-in",
            harness,
            Some(match signed_in {
                true => ui::Tone::Secondary,
                false => ui::Tone::Primary,
            }),
            cx,
        );
        let again = ui::text_button("retry", "Try again", retry.is_some()).when_some(
            retry,
            |b, (text, attachments)| {
                b.on_click(
                    cx.listener(move |this, _, _, cx| this.retry(&text, attachments.clone(), cx)),
                )
            },
        );
        let how = match harness {
            chasm_model::Harness::Pi => "type /login in Pi to sign in to a provider",
            _ => "sign in",
        };
        let (title, detail) = signed_out_text(harness, signed_in, how);
        div()
            .flex()
            .flex_col()
            .gap(style::space::S8)
            .pt(style::r(11.))
            .px(style::space::S14)
            .pb(style::space::S12)
            .border_1()
            .border_color(style::mix(style::fail(), 0.35, style::border()))
            .rounded(style::radius::R10)
            .bg(style::mix(style::fail(), 0.04, style::panel()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(style::space::S8)
                    .ty(style::ty::UI)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(style::strong())
                    .child(icon(Icon::Warn, style::icon::I13).text_color(style::fail()))
                    .child(title),
            )
            .child(
                div()
                    .pl(style::r(21.))
                    .ty(style::ty::LABEL)
                    .text_color(style::text2())
                    .child(detail),
            )
            .child(
                div()
                    .pl(style::r(21.))
                    .flex()
                    .items_center()
                    .gap(style::space::S8)
                    .child(sign_in)
                    .child(again),
            )
            .into_any_element()
    }

    /// A turn's error: a short label for an error of a known shape, with
    /// the whole message in its tooltip and copied by its Copy, and Try
    /// again while the error ends the transcript.
    pub(in crate::chat::rows) fn render_error(
        &self,
        key: &RowKey,
        notice: &chasm_model::ItemId,
        message: &str,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = crate::chat::error_label::error_label(message);
        let text = format!("Error · {}", label.as_deref().unwrap_or(message));
        let can_act = self.mode == crate::chat::Mode::Active && self.hub.read(cx).state().can_act();
        let again =
            (self.retry_failed(notice, cx))
                .filter(|_| can_act)
                .map(|(text, attachments)| {
                    ui::text_button("retry", "Try again", true)
                        .debug_selector(|| "retry".to_owned())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.retry(&text, attachments.clone(), cx)
                        }))
                });
        let group = group_name("error", key);
        let copy = label.is_some().then(|| {
            let (of, whole) = (CopyOf::Error(notice.clone()), message.to_owned());
            let idle = self.copying(&of).is_none();
            let copied = of.clone();
            self.copy_control(
                "copy-error",
                "Copy",
                of,
                move |this, cx| this.copied(copied.clone(), whole.clone(), cx),
                cx,
            )
            .when(idle, |d| Hover::revealed(d, &group))
        });
        let actions = (copy.is_some() || again.is_some()).then(|| {
            div()
                .flex()
                .items_center()
                .gap(style::space::S8)
                .children(again)
                .children(copy)
                .into_any_element()
        });
        let tip = label.map(|_| SharedString::from(message.to_owned()));
        div()
            .group(group.clone())
            .child(Hover::probe(group))
            .child(divider(
                text,
                style::fail(),
                None,
                actions,
                self.select_at(ix, 0),
                tip,
                false,
            ))
            .into_any_element()
    }

    /// The prompt to send again for the failed turn whose error is
    /// `notice`: while the agent is idle after that turn failed and
    /// nothing follows the error.
    pub(in crate::chat::rows) fn retry_failed(
        &self,
        notice: &chasm_model::ItemId,
        cx: &App,
    ) -> Option<(String, Vec<chasm_model::Attachment>)> {
        let live = self.live_ref(cx)?;
        if !matches!(live.state.turn, chasm_model::TurnState::Idle {}) {
            return None;
        }
        // Errors outside a turn's end, such as a refused speed or mode
        // change, have no prompt of theirs to send.
        let failed = (live.state.last_turn_end.as_ref())
            .filter(|end| matches!(end.outcome, chasm_model::TurnOutcome::Error { .. }))
            .map(|end| end.turn);
        let hub = self.hub.read(cx);
        let view = self.view(hub, &ScopeId::Main {})?;
        // A turn's diff, drawn with its files card, may come after.
        let last = view.rows.values().rev().find(|r| {
            !matches!(
                r.item.body,
                ItemBody::TurnDiff { .. } | ItemBody::SkillInstructions { .. }
            )
        })?;
        if last.item.id != *notice || failed.is_none() || last.item.turn != failed {
            return None;
        }
        self.retry_prompt(notice, cx)
    }

    /// The prompt the agent refused at `notice`, while no prompt followed
    /// it, none is on its way and the composer is empty.
    pub(in crate::chat::rows) fn retry_prompt(
        &self,
        notice: &chasm_model::ItemId,
        cx: &App,
    ) -> Option<(String, Vec<chasm_model::Attachment>)> {
        let actions = self.actions.read(cx);
        // A retry goes out through the follow-up, set aside while
        // answering.
        if self.answering.is_some()
            || (actions.draft(self.session)).is_some_and(|d| !d.is_blank() || d.sending())
        {
            return None;
        }
        // A prompt sent, until it shows in the transcript, would go after
        // the failed one.
        let queued = self.live_ref(cx).is_some_and(|l| !l.queued.is_empty());
        if queued || actions.prompts.all(self.session).next().is_some() {
            return None;
        }
        let hub = self.hub.read(cx);
        let view = self.view(hub, &ScopeId::Main {})?;
        let mut prompt = None;
        let mut seen = false;
        for r in view.rows.values() {
            match &r.item.body {
                ItemBody::UserMessage { .. } if seen => return None,
                ItemBody::UserMessage {
                    text, attachments, ..
                } => prompt = Some((text.clone(), attachments.clone())),
                _ if r.item.id == *notice => seen = true,
                _ => {}
            }
        }
        prompt.filter(|_| seen)
    }

    pub(in crate::chat::rows) fn retry(
        &mut self,
        text: &str,
        attachments: Vec<chasm_model::Attachment>,
        cx: &mut Context<Self>,
    ) {
        // The draft goes as it is, not through the editor: an edit there
        // reaches the draft after the send and would put the prompt back.
        let session = self.session;
        self.actions.update(cx, |a, cx| {
            a.edited(session, text, cx);
            a.set_attachments(session, attachments, cx);
            a.send(session, chasm_protocol::SendMode::Queue, cx);
        });
    }
}

/// A notice across the transcript, its text selectable as `select`.
pub(in crate::chat::rows) fn notice_row(
    notice: &Notice,
    action: Option<AnyElement>,
    select: Select,
) -> AnyElement {
    let rules = match notice {
        Notice::Restarted { rules } => rules.as_slice(),
        _ => &[],
    };
    notice_with_rules(notice, action, select, rules)
}

pub(in crate::chat::rows) fn notice_with_rules(
    notice: &Notice,
    action: Option<AnyElement>,
    select: Select,
    rules: &[PermissionRule],
) -> AnyElement {
    let (text, color) = notice_text(notice);
    divider(
        with_kept_rules(text, rules),
        color,
        notice_glyph(notice),
        action,
        select,
        match notice {
            Notice::Goal { objective, .. } => Some(objective.clone().into()),
            _ => kept_rules_tip(rules),
        },
        matches!(notice, Notice::Goal { .. }),
    )
}

/// A change to the agent's context, its text selectable as `select`: a
/// compaction while it runs and once it ended, or a reset. Hovered, it
/// tells when it happened.
pub(crate) fn context_row(
    notice: &Notice,
    status: ItemStatus,
    at_ms: i64,
    select: Select,
) -> AnyElement {
    let (text, color) = context_text(notice, status);
    let glyph = match (notice, status) {
        (Notice::Compacting {}, ItemStatus::Streaming) => {
            Some(crate::chat::ui::spinner(style::icon::I12, style::faint()))
        }
        _ => notice_glyph(notice),
    };
    let when = crate::chat::heartbeats::clock(at_ms, crate::sidebar::now_ms());
    let tip = (!when.is_empty()).then(|| SharedString::from(when));
    divider(text, color, glyph, None, select, tip, false)
}

/// What a [`context_row`] says, and in what color: a compaction no
/// longer running says it stopped.
pub(crate) fn context_text(notice: &Notice, status: ItemStatus) -> (String, Rgba) {
    match (notice, status) {
        (Notice::Compacting {}, status) if status != ItemStatus::Streaming => {
            ("Compaction stopped".to_owned(), style::wait())
        }
        _ => notice_text(notice),
    }
}

/// What a notice's divider says, and in what color.
pub(in crate::chat::rows) fn notice_text(notice: &Notice) -> (String, Rgba) {
    match notice {
        Notice::ProviderRetry { retry } => (
            crate::chat::dock::retry_text(retry, "Retried", None),
            style::wait(),
        ),
        Notice::Compacted {
            pre_tokens,
            post_tokens,
        } => {
            let k = |n: u64| format!("{}k", (n + 500) / 1000);
            let text = match (pre_tokens, post_tokens) {
                (Some(a), Some(b)) => format!("Context compacted · {} → {} tokens", k(*a), k(*b)),
                _ => "Context compacted".to_owned(),
            };
            (text, style::faint())
        }
        Notice::Compacting {} => ("Compacting context…".to_owned(), style::faint()),
        Notice::CompactFailed { message } => (
            match message {
                Some(message) => format!("Couldn't compact context · {message}"),
                None => "Couldn't compact context".to_owned(),
            },
            style::fail(),
        ),
        Notice::ContextReset { cause } => (reset_text(*cause).to_owned(), style::faint()),
        Notice::Interrupted {} => ("Interrupted".to_owned(), style::wait()),
        Notice::Vcs { kind, branch, .. } => (vcs_text(kind, branch.as_deref()), style::faint()),
        Notice::Published {
            provider,
            identifier,
            action,
            ..
        } => (
            published_text(provider, identifier, action.as_deref()),
            style::faint(),
        ),
        Notice::Note { text, warn, .. } => (
            text.clone(),
            if *warn { style::wait() } else { style::faint() },
        ),
        Notice::ModelChanged { model } => (
            format!("Model changed to {}", chasm_model::model_short_name(model)),
            style::faint(),
        ),
        Notice::Goal { objective, status } => crate::chat::goal::notice_text(objective, *status),
        Notice::RunEnded { outcome } => (run_ended(outcome), style::faint()),
        Notice::Restarted { .. } => ("Started the agent again".to_owned(), style::faint()),
        Notice::Error { message } => (format!("Error · {message}"), style::fail()),
        Notice::SignedOut {} => ("Not signed in".to_owned(), style::fail()),
        Notice::Forked { title, .. } => (
            match title {
                Some(title) => format!("Forked from “{title}”"),
                None => "Forked from another session".to_owned(),
            },
            style::faint(),
        ),
        Notice::SideChat { title, .. } => (
            match title {
                Some(title) => format!("Context from “{title}”"),
                None => "Context from another session".to_owned(),
            },
            style::faint(),
        ),
        Notice::HandedOver { harness, title, .. } => (
            match title {
                Some(title) => format!(
                    "Handed over from {} · “{title}”",
                    crate::harness::short_name(*harness)
                ),
                None => format!("Handed over from {}", crate::harness::short_name(*harness)),
            },
            style::faint(),
        ),
        Notice::Imported { omitted, .. } => (
            match omitted {
                0 => "Earlier, outside Chasm".to_owned(),
                1 => "Earlier, outside Chasm · 1 earlier prompt not shown".to_owned(),
                n => format!("Earlier, outside Chasm · {n} earlier prompts not shown"),
            },
            style::faint(),
        ),
        Notice::Rewound {
            prompt,
            files,
            context,
            ..
        } => (rewound(prompt, files, *context), style::faint()),
    }
}

/// What a context reset's divider says, by what caused it.
pub(in crate::chat::rows) fn reset_text(cause: ResetCause) -> &'static str {
    match cause {
        ResetCause::Clear | ResetCause::Other => "Context cleared",
        ResetCause::PlanExit => "Context cleared to carry out the plan",
        ResetCause::FreshSession => "Context cleared for a fresh session",
        ResetCause::Onboarding => "Context cleared after onboarding",
    }
}

/// The glyph before a notice's text, for those that have one.
pub(in crate::chat::rows) fn notice_glyph(notice: &Notice) -> Option<AnyElement> {
    let faint = |glyph| {
        Some(
            icon(glyph, style::icon::I12)
                .text_color(style::faint())
                .into_any_element(),
        )
    };
    match notice {
        Notice::Compacting {} | Notice::Compacted { .. } | Notice::CompactFailed { .. } => {
            faint(Icon::Compact)
        }
        Notice::Forked { .. } => faint(Icon::Fork),
        Notice::Goal { .. } => faint(Icon::Target),
        Notice::SideChat { .. } => faint(Icon::Messages),
        Notice::Rewound { .. } => faint(Icon::Undo),
        Notice::HandedOver { harness, .. } | Notice::Imported { harness, .. } => Some(
            crate::harness::mark(*harness, style::icon::I12, style::faint(), 0.8)
                .into_any_element(),
        ),
        _ => None,
    }
}

/// A hairline across the transcript with `text` in `color` at its middle,
/// after `glyph` and before `action`; hovering the text shows `tip`.
pub(in crate::chat::rows) fn divider(
    text: String,
    color: Rgba,
    glyph: Option<AnyElement>,
    action: Option<AnyElement>,
    select: Select,
    tip: Option<SharedString>,
    single_line: bool,
) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap_3()
        .ty(style::ty::CAPTION)
        .text_color(color)
        .child(
            div()
                .flex_1()
                .h(style::border::HAIRLINE)
                .bg(style::border()),
        )
        .children(glyph)
        .child(
            div()
                .id("notice-text")
                .flex_none()
                .max_w(relative(0.8))
                .map(|d| {
                    if single_line {
                        d.truncate().child(text)
                    } else {
                        d.child(plain(text).selectable(Some(select)))
                    }
                })
                .when_some(tip, |d, tip| {
                    d.tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
                }),
        )
        .children(action)
        .child(
            div()
                .flex_1()
                .h(style::border::HAIRLINE)
                .bg(style::border()),
        )
        .into_any_element()
}

/// What the agent's git command did: "Pushed main".
pub(in crate::chat::rows) fn vcs_text(kind: &str, branch: Option<&str>) -> String {
    let on = |word: &str, joint: &str| match branch {
        Some(b) => format!("{word}{joint}{b}"),
        None => word.to_owned(),
    };
    match kind {
        "commit" => on("Committed", " on "),
        "push" => on("Pushed", " "),
        "checkout" => on("Switched branch", " to "),
        "pull" => on("Pulled", " into "),
        "merge" => on("Merged", " into "),
        "rebase" => on("Rebased", " "),
        other => on(&format!("Changed the repository ({other})"), " on "),
    }
}

/// What the agent did with a pull request: "Opened PR #12".
pub(in crate::chat::rows) fn published_text(
    provider: &str,
    identifier: &str,
    action: Option<&str>,
) -> String {
    let change = match provider {
        "gitlab" => format!("MR !{identifier}"),
        "gerrit" => format!("change {identifier}"),
        _ => format!("PR #{identifier}"),
    };
    match action {
        Some("created") => format!("Opened {change}"),
        Some("edited") => format!("Edited {change}"),
        Some("merged") => format!("Merged {change}"),
        Some("commented") => format!("Commented on {change}"),
        Some("closed") => format!("Closed {change}"),
        Some("reopened") => format!("Reopened {change}"),
        Some("ready") => format!("Marked {change} ready for review"),
        Some("draft") => format!("Marked {change} as a draft"),
        Some("auto-merge-enabled") => format!("Turned on auto-merge for {change}"),
        Some("auto-merge-disabled") => format!("Turned off auto-merge for {change}"),
        Some("pushed") => format!("Pushed to {change}"),
        Some("checked-out") => format!("Checked out {change}"),
        Some("started") => format!("Working on {change}"),
        _ => format!("Updated {change}"),
    }
}

pub(in crate::chat::rows) fn run_ended(outcome: &RunOutcome) -> String {
    match outcome {
        RunOutcome::Exited {
            status: Some(0), ..
        } => "Agent exited".to_owned(),
        RunOutcome::Exited {
            status: Some(s), ..
        } => format!("Agent exited with status {s}"),
        RunOutcome::Exited {
            signal: Some(9), ..
        } => "Agent was killed".to_owned(),
        RunOutcome::Exited {
            signal: Some(s), ..
        } => format!("Agent ended by signal {s}"),
        RunOutcome::Exited { .. } => "Agent exited".to_owned(),
        RunOutcome::Stopped {} => "Agent stopped".to_owned(),
        RunOutcome::Restarted {} => "Agent stopped to restart".to_owned(),
        RunOutcome::IdleStopped {} => "Agent stopped while idle".to_owned(),
        RunOutcome::Interrupted {
            reason: InterruptReason::HostRestart,
        } => "Run lost when the machine restarted".to_owned(),
        RunOutcome::Interrupted {
            reason: InterruptReason::ShimCrash,
        } => "Run lost: its chasm-shim crashed".to_owned(),
        RunOutcome::SpawnFailed { message } => format!("The agent didn't start: {message}"),
        RunOutcome::Rewound {
            prompt,
            files,
            context,
            ..
        } => rewound(prompt, files, *context),
    }
}

/// The name a kept rule goes by: what it allows of its tool, else the
/// tool.
pub(in crate::chat::rows) fn rule_name(rule: &PermissionRule) -> &str {
    rule.content.as_deref().unwrap_or(&rule.tool)
}

/// Name the one rule kept, or count several, which [`kept_rules_tip`] lists.
pub(in crate::chat::rows) fn with_kept_rules(text: String, rules: &[PermissionRule]) -> String {
    match rules {
        [] => text,
        [rule] => format!("{text} · kept your “always allow {}” rule", rule_name(rule)),
        rules => format!("{text} · kept your {} always-allow rules", rules.len()),
    }
}

/// The rules the divider counts, one per line, for its tooltip.
pub(in crate::chat::rows) fn kept_rules_tip(rules: &[PermissionRule]) -> Option<SharedString> {
    (rules.len() > 1).then(|| {
        rules
            .iter()
            .map(|r| format!("Always allow {}", rule_name(r)))
            .collect::<Vec<_>>()
            .join("\n")
            .into()
    })
}

/// A rewind's notice: where it went back to, what became of the files, and
/// whether the agent gets the conversation kept as context.
pub(in crate::chat::rows) fn rewound(
    prompt: &str,
    files: &chasm_model::RewoundFiles,
    context: bool,
) -> String {
    let files = match files {
        chasm_model::RewoundFiles::Kept {} => String::new(),
        chasm_model::RewoundFiles::Restored { paths: 1 } => " · 1 file restored".to_owned(),
        chasm_model::RewoundFiles::Restored { paths } => format!(" · {paths} files restored"),
        chasm_model::RewoundFiles::Failed { message } => {
            format!(" · files not restored: {message}")
        }
    };
    let context = match context {
        true => " · the agent gets the earlier conversation with the next prompt",
        false => "",
    };
    format!("Rewound to before “{prompt}”{files}{context}")
}

/// What the signed-out notice says: its title, and what to do, where `how`
/// says how the harness's terminal signs in. Claude, unless chasmd finds it
/// signed out (`signed_in` is false), isn't said to have no account: one of
/// its processes can refuse a prompt for want of a login the profile has.
fn signed_out_text(harness: chasm_model::Harness, signed_in: bool, how: &str) -> (String, String) {
    let name = harness.display_name();
    if signed_in && harness == chasm_model::Harness::Claude {
        return (
            format!("{name} couldn't use its sign-in"),
            format!(
                "{name} said it was signed out, so the turn didn't start. Try again; if it \
                 says so again, sign in."
            ),
        );
    }
    (
        format!("Not signed in to {name}"),
        format!(
            "{name} has no account to send the prompt with, so the turn didn't start. Sign in \
             opens a terminal where you {how}; then try again."
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_claude_found_signed_out_is_said_to_have_no_account() {
        use chasm_model::Harness;
        let text = |harness, signed_in| signed_out_text(harness, signed_in, "sign in");
        let (title, detail) = text(Harness::Claude, false);
        assert_eq!(title, "Not signed in to Claude Code");
        assert!(detail.contains("has no account"), "{detail}");
        let (title, detail) = text(Harness::Claude, true);
        assert_eq!(title, "Claude Code couldn't use its sign-in");
        assert!(!detail.contains("no account"), "{detail}");
        // Pi is never checked, so taken as signed in says nothing of it.
        assert!(text(Harness::Pi, true).0.starts_with("Not signed in to"));
    }

    #[test]
    fn a_rewind_lists_kept_rules_alongside_the_file_and_context_outcomes() {
        let rules = ["Read", "Write"].map(|tool| PermissionRule {
            tool: tool.into(),
            content: None,
        });
        let restored = chasm_model::RewoundFiles::Restored { paths: 1 };
        assert_eq!(
            with_kept_rules(rewound("edit", &restored, false), &rules[..1]),
            "Rewound to before “edit” · 1 file restored · kept your “always allow Read” rule"
        );
        let failed = chasm_model::RewoundFiles::Failed {
            message: "busy".into(),
        };
        assert_eq!(
            with_kept_rules(rewound("edit", &failed, true), &rules),
            "Rewound to before “edit” · files not restored: busy · the agent gets the earlier \
             conversation with the next prompt · kept your 2 always-allow rules"
        );
        assert_eq!(
            kept_rules_tip(&rules).as_deref(),
            Some("Always allow Read\nAlways allow Write")
        );
    }
}
