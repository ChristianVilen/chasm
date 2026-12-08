//! The sheet that rewinds a session to before one of its prompts: what
//! leaves the conversation, what restoring the files would change, and
//! the choice to restore them, from chasmd's preview, before the user
//! confirms.

use chasm_model::{ActionId, ItemId, SessionId};
use chasm_protocol::{ActResult, Action, FetchBody, FetchId, FetchReq, RewindFiles, RewindPreview};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyBinding, Window, actions, div,
    prelude::*, px,
};

use crate::actions::draft::describe;
use crate::fmt::plural;
use crate::icons::Icon;
use crate::remove_worktree::{
    Look, block, button, checkbox, checking, fetch_error, line, note, sheet, title,
};
use crate::style;
use crate::style::Typed as _;
use crate::sync::{Acked, Fetched, SyncHub};

/// Paths the sheet lists before summing up the rest.
const PATHS_SHOWN: usize = 8;
/// Characters of the prompt the sheet quotes.
const QUOTED: usize = 160;

actions!(rewind, [Dismiss]);

pub fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Dismiss, Some("RewindSheet"))]);
}

/// What the sheet asks of the shell: either way, to close it.
pub enum RewindEvent {
    Dismissed,
    Rewound,
}

enum Stage {
    Checking(FetchId),
    Review {
        preview: Box<RewindPreview>,
        error: Option<String>,
    },
    /// The preview it was confirmed on, shown again if it is refused.
    Rewinding(ActionId, Box<RewindPreview>),
    /// There was no preview.
    Unavailable(String),
}

pub struct Rewind {
    hub: Entity<SyncHub>,
    session: SessionId,
    to: ItemId,
    /// The prompt's text, quoted.
    prompt: String,
    files: bool,
    stage: Stage,
    focus: FocusHandle,
}

impl EventEmitter<RewindEvent> for Rewind {}

impl Focusable for Rewind {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Rewind {
    pub fn new(
        session: SessionId,
        to: ItemId,
        prompt: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let hub = SyncHub::global(cx);
        cx.subscribe(&hub, |this: &mut Self, _, acked: &Acked, cx| {
            this.acked(acked, cx)
        })
        .detach();
        cx.subscribe(&hub, |this: &mut Self, _, fetched: &Fetched, cx| {
            this.fetched(fetched, cx)
        })
        .detach();
        cx.observe(&hub, |_, _, cx| cx.notify()).detach();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let mut this = Self {
            hub,
            session,
            to,
            prompt,
            files: false,
            stage: Stage::Unavailable(String::new()),
            focus,
        };
        this.check(cx);
        this
    }

    fn check(&mut self, cx: &mut Context<Self>) {
        let what = FetchReq::RewindPreview {
            session: self.session,
            to: self.to.clone(),
        };
        self.stage = Stage::Checking(self.hub.update(cx, |hub, _| hub.fetch(what)));
        cx.notify();
    }

    fn fetched(&mut self, fetched: &Fetched, cx: &mut Context<Self>) {
        let Stage::Checking(req) = self.stage else {
            return;
        };
        if fetched.req != req {
            return;
        }
        self.stage = match &fetched.body {
            Ok(FetchBody::RewindPreview { preview }) => Stage::Review {
                preview: Box::new(preview.clone()),
                error: None,
            },
            Ok(_) => Stage::Unavailable("chasmd answered something else.".into()),
            Err(e) => Stage::Unavailable(format!("It can't be rewound: {}", fetch_error(e))),
        };
        cx.notify();
    }

    fn confirm(&mut self, cx: &mut Context<Self>) {
        let Stage::Review { preview, error } = &mut self.stage else {
            return;
        };
        if preview.refused.is_some() {
            return;
        }
        if !self.hub.read(cx).state().can_act() {
            *error = Some("chasmd isn't connected.".into());
            cx.notify();
            return;
        }
        let action = Action::Rewind {
            session: self.session,
            to: self.to.clone(),
            files: self.files && restorable(preview),
        };
        let preview = preview.clone();
        let id = self.hub.update(cx, |hub, _| hub.act(action));
        self.stage = Stage::Rewinding(id, preview);
        cx.notify();
    }

    fn acked(&mut self, acked: &Acked, cx: &mut Context<Self>) {
        let Stage::Rewinding(id, preview) = &self.stage else {
            return;
        };
        if acked.id != *id {
            return;
        }
        match &acked.result {
            ActResult::Done { .. } => cx.emit(RewindEvent::Rewound),
            ActResult::Rejected { reason } => {
                self.stage = Stage::Review {
                    preview: preview.clone(),
                    error: Some(format!("Not rewound: {}", describe(reason))),
                };
            }
        }
        cx.notify();
    }

    fn body(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let col = || div().flex().flex_col().gap(px(10.));
        match &self.stage {
            Stage::Checking(_) => checking("Looking at what changed since…", cx),
            Stage::Rewinding(..) => checking("Rewinding…", cx),
            Stage::Unavailable(message) => note(message, style::fail()).into_any_element(),
            Stage::Review { preview, error } => {
                // Refused, what it would do doesn't apply: only why.
                if let Some(refused) = &preview.refused {
                    return div()
                        .debug_selector(|| "rewind-refused".into())
                        .child(note(
                            &format!("It can't be rewound: {refused}"),
                            style::fail(),
                        ))
                        .into_any_element();
                }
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
                c = c.child(self.files_part(preview, cx));
                c.when_some(error.clone(), |c, e| c.child(note(&e, style::fail())))
                    .into_any_element()
            }
        }
    }

    /// Whether the files can be restored too, and what that changes.
    fn files_part(&self, preview: &RewindPreview, cx: &mut Context<Self>) -> gpui::AnyElement {
        let col = div()
            .debug_selector(|| "rewind-files".into())
            .flex()
            .flex_col()
            .gap(px(8.));
        match &preview.files {
            RewindFiles::Unavailable { reason } => col
                .child(note(
                    &format!("The files can't be restored: {reason}"),
                    style::muted(),
                ))
                .into_any_element(),
            RewindFiles::Available { changed: 0, .. } => col
                .child(note(
                    "The files are as they were before this prompt.",
                    style::muted(),
                ))
                .into_any_element(),
            RewindFiles::Available {
                paths,
                changed,
                commits_since,
                sharing,
            } => {
                let mut col = col.child(
                    checkbox("rewind-files", "Also restore files", self.files).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.files = !this.files;
                            cx.notify();
                        }),
                    ),
                );
                if !self.files {
                    return col
                        .child(note(
                            &format!(
                                "{} changed since stay as they are.",
                                plural(*changed as usize, "file", "files")
                            ),
                            style::faint(),
                        ))
                        .into_any_element();
                }
                let mut rows: Vec<_> = (paths.iter().take(PATHS_SHOWN))
                    .map(|(status, path)| {
                        let (color, what) = match status {
                            // From now to then: an added path comes back.
                            'A' => (style::run(), "brought back"),
                            'D' => (style::fail(), "deleted"),
                            _ => (style::wait(), "changed back"),
                        };
                        line(&status.to_string(), color, path.clone(), what.into())
                    })
                    .collect();
                let rest = *changed as usize - paths.len().min(PATHS_SHOWN);
                if rest > 0 {
                    rows.push(line(
                        " ",
                        style::muted(),
                        format!("and {rest} more"),
                        String::new(),
                    ));
                }
                col = col.child(block(
                    Icon::Undo,
                    format!(
                        "{} go back to before this prompt",
                        plural(*changed as usize, "file", "files")
                    ),
                    style::wait(),
                    rows,
                ));
                if *commits_since > 0 {
                    col = col.child(note(
                        &format!(
                            "{} made since stay, and the branch with them; only the files go back.",
                            plural(*commits_since as usize, "commit", "commits")
                        ),
                        style::muted(),
                    ));
                }
                if !sharing.is_empty() {
                    col = col.child(note(
                        &format!(
                            "Also in this worktree: {}. Their edits go back too.",
                            sharing.join(", ")
                        ),
                        style::wait(),
                    ));
                }
                col.into_any_element()
            }
        }
    }
}

/// Whether the preview's files can be restored and differ.
fn restorable(preview: &RewindPreview) -> bool {
    matches!(preview.files, RewindFiles::Available { changed, .. } if changed > 0)
}

/// The start of `text` on one line, at most [`QUOTED`] characters.
fn quoted(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(QUOTED) {
        Some((at, _)) => format!("“{}…”", &line[..at]),
        None => format!("“{line}”"),
    }
}

impl Render for Rewind {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let review = match &self.stage {
            Stage::Review { preview, .. } => Some((
                preview.refused.is_some(),
                preview.prompts,
                self.files && restorable(preview),
            )),
            _ => None,
        };
        let retry = matches!(self.stage, Stage::Unavailable(_));
        let mut buttons = div().flex().gap(px(8.)).justify_end().child(
            button("rewind-cancel", "Cancel", Look::Quiet)
                .child(
                    div()
                        .ty(style::ty::MICRO)
                        .text_color(style::faint())
                        .child("esc"),
                )
                .on_click(cx.listener(|_, _, _, cx| cx.emit(RewindEvent::Dismissed))),
        );
        if let Some((refused, _, files)) = review {
            let label = if files {
                "Rewind and restore files"
            } else {
                "Rewind"
            };
            buttons = buttons.child(
                button(
                    "rewind-confirm",
                    label,
                    if files { Look::Danger } else { Look::Plain },
                )
                .when(refused, |b| b.opacity(0.45).cursor_default())
                .when(!refused, |b| {
                    b.on_click(cx.listener(|this, _, _, cx| this.confirm(cx)))
                }),
            );
        } else if retry {
            buttons = buttons.child(
                button("rewind-again", "Check again", Look::Plain)
                    .on_click(cx.listener(|this, _, _, cx| this.check(cx))),
            );
        }
        let removed = match review {
            Some((_, 2, _)) => "This prompt and the one after it leave the conversation, and \
                                the agent goes on from before it. The prompt goes back to the \
                                composer."
                .to_owned(),
            Some((_, n, _)) if n > 2 => format!(
                "This prompt and the {} after it leave the conversation, and the agent \
                 goes on from before it. The prompt goes back to the composer.",
                plural(n as usize - 1, "prompt", "prompts")
            ),
            _ => "This prompt and what followed it leave the conversation, and the agent \
                  goes on from before it. The prompt goes back to the composer."
                .to_owned(),
        };
        // What a rewind does shows only for one that can go ahead.
        let can_go = match &self.stage {
            Stage::Review { preview, .. } => preview.refused.is_none(),
            Stage::Rewinding(..) => true,
            Stage::Checking(_) | Stage::Unavailable(_) => false,
        };
        let body = self.body(cx);
        sheet(
            "RewindSheet",
            &self.focus,
            window,
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(title("Edit from here?", ""))
                .child(
                    div()
                        .px(px(11.))
                        .py(px(8.))
                        .rounded(style::radius::R8)
                        .bg(style::panel2())
                        .border_1()
                        .border_color(style::border())
                        .child(note(&quoted(&self.prompt), style::text2())),
                )
                .when(can_go, |c| {
                    c.child(
                        div()
                            .debug_selector(|| "rewind-removed".into())
                            .child(note(&removed, style::muted())),
                    )
                })
                .child(body)
                .when(can_go, |c| {
                    c.child(
                        div()
                            .debug_selector(|| "rewind-undo-note".into())
                            .child(note(
                                "You can undo it until you send the next prompt.",
                                style::faint(),
                            )),
                    )
                })
                .child(buttons),
        )
        .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(RewindEvent::Dismissed)))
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

    /// A refused rewind says only why: not what it would do to the files
    /// or that it could be undone.
    #[gpui::test]
    fn a_refused_rewind_says_only_why(cx: &mut TestAppContext) {
        cx.update(|cx| {
            SyncHub::init_offline(cx);
            init(cx);
        });
        let (sheet, cx) = cx.add_window_view(|window, cx| {
            Rewind::new(
                format!("{:026}", 1).parse().unwrap(),
                ItemId::message_block(chasm_model::RunSeq(1), "m", 0),
                "fix it".into(),
                window,
                cx,
            )
        });
        let review = |refused: Option<&str>, sheet: &Entity<Rewind>, cx: &mut VisualTestContext| {
            sheet.update(cx, |sheet, cx| {
                sheet.stage = Stage::Review {
                    preview: Box::new(preview(refused)),
                    error: None,
                };
                cx.notify();
            });
            frames(cx);
        };
        review(
            Some("the agent can't go back to an earlier prompt"),
            &sheet,
            cx,
        );
        assert!(shows(cx, "rewind-refused"));
        for part in ["rewind-files", "rewind-removed", "rewind-undo-note"] {
            assert!(!shows(cx, part), "{part}");
        }

        review(None, &sheet, cx);
        assert!(!shows(cx, "rewind-refused"));
        for part in ["rewind-files", "rewind-removed", "rewind-undo-note"] {
            assert!(shows(cx, part), "{part}");
        }

        // Nor with no preview at all.
        sheet.update(cx, |sheet, cx| {
            sheet.stage = Stage::Unavailable("It can't be rewound: gone".into());
            cx.notify();
        });
        frames(cx);
        assert!(!shows(cx, "rewind-removed"));
        assert!(!shows(cx, "rewind-undo-note"));
    }
}
