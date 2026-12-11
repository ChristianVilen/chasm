//! The sheet that rewinds a session to before one of its prompts, which
//! goes back to the composer: a confirm of one sentence, with a line on
//! the files changed since and the choice to restore them, and the agents
//! the rewound part started, which go with it, from chasmd's preview.

use chasm_model::{ActionId, ItemId, SessionId};
use chasm_protocol::{
    ActResult, Action, FetchBody, FetchId, FetchReq, RewindFiles, RewindPreview, RewoundAgent,
};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyBinding, Window, actions, div,
    prelude::*, px,
};

use crate::actions::draft::describe;
use crate::fmt::plural;
use crate::icons::Icon;
use crate::sheet::{
    Look, block, button, checking, fetch_error, inline_error, kbd, line, note, sheet, title,
};
use crate::style;
use crate::sync::{Acked, Fetched, SyncHub};

/// Paths the files line names before counting the rest.
const PATHS_NAMED: usize = 3;

actions!(rewind, [Dismiss, Confirm]);

const KEY_CONTEXT: &str = "RewindSheet";

pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", Dismiss, Some(KEY_CONTEXT)),
        KeyBinding::new("enter", Confirm, Some(KEY_CONTEXT)),
    ]);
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
        let mut this = Self {
            hub,
            session,
            to,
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
        let me = cx.weak_entity();
        self.stage = Stage::Checking(
            self.hub
                .update(cx, |hub, _| hub.fetch_to(what, me, Self::fetched)),
        );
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

    /// Rewinds, restoring the files too if `files` and they differ.
    fn confirm(&mut self, files: bool, cx: &mut Context<Self>) {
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
            files: files && restorable(preview),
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
            ActResult::Done { .. } => cx.emit(RewindEvent::Rewound {
                kept_branches: (preview.agents.iter())
                    .filter_map(|a| a.keeps_branch.clone())
                    .collect(),
            }),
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
            Stage::Unavailable(message) => inline_error(message).into_any_element(),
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
                let mut c =
                    col().child(div().debug_selector(|| "rewind-removed".into()).child(note(
                        "The chat goes back to before this prompt, which returns to the \
                         composer.",
                        style::muted(),
                    )));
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
                    .children(files_part(preview))
                    .when_some(error.clone(), |c, e| c.child(inline_error(&e)))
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
fn files_part(preview: &RewindPreview) -> Option<gpui::AnyElement> {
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
            if *commits_since > 0 {
                col = col.child(note(
                    &format!(
                        "Restoring leaves the {} since, and the branch, where they are.",
                        plural(*commits_since as usize, "commit", "commits")
                    ),
                    style::faint(),
                ));
            }
            if !sharing.is_empty() {
                col = col.child(note(
                    &format!(
                        "Restoring also undoes the edits of {}, in this worktree too.",
                        sharing.join(", ")
                    ),
                    style::wait(),
                ));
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
        // Only a preview that can go ahead offers to.
        let review = match &self.stage {
            Stage::Review { preview, .. } if preview.refused.is_none() => Some(restorable(preview)),
            _ => None,
        };
        let retry = matches!(self.stage, Stage::Unavailable(_));
        let mut buttons = div().flex().gap(px(8.)).justify_end().child(
            button("rewind-cancel", "Cancel", Look::Quiet)
                .child(kbd("esc", Look::Quiet))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(RewindEvent::Dismissed))),
        );
        if let Some(restorable) = review {
            if restorable {
                buttons = buttons.child(
                    button("rewind-restore", "Restore files too", Look::Danger)
                        .on_click(cx.listener(|this, _, _, cx| this.confirm(true, cx))),
                );
            }
            let label = if restorable {
                "Rewind, keep files"
            } else {
                "Rewind"
            };
            buttons = buttons.child(
                button("rewind-confirm", label, Look::Plain)
                    .debug_selector(|| "rewind-confirm".into())
                    .child(kbd("↵", Look::Plain))
                    .on_click(cx.listener(|this, _, _, cx| this.confirm(false, cx))),
            );
        } else if retry {
            buttons = buttons.child(
                button("rewind-again", "Check again", Look::Plain)
                    .on_click(cx.listener(|this, _, _, cx| this.check(cx))),
            );
        }
        let body = self.body(cx);
        sheet(
            KEY_CONTEXT,
            &self.focus,
            window,
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(title("Edit from here?", ""))
                .child(body)
                .child(buttons),
        )
        .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(RewindEvent::Dismissed)))
        .on_action(cx.listener(|this, _: &Confirm, _, cx| this.confirm(false, cx)))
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

    /// A refused rewind says only why: not what it would do.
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
        for part in ["rewind-removed", "rewind-confirm"] {
            assert!(!shows(cx, part), "{part}");
        }

        review(None, &sheet, cx);
        assert!(!shows(cx, "rewind-refused"));
        for part in ["rewind-removed", "rewind-confirm"] {
            assert!(shows(cx, part), "{part}");
        }

        // Files that can't be restored say why, in one line.
        sheet.update(cx, |sheet, cx| {
            let mut p = preview(None);
            p.files = RewindFiles::Unavailable {
                reason: "the session's directory isn't in a git repository".into(),
            };
            sheet.stage = Stage::Review {
                preview: Box::new(p),
                error: None,
            };
            cx.notify();
        });
        frames(cx);
        assert!(shows(cx, "rewind-files"));
        assert!(shows(cx, "rewind-confirm"));
        assert!(!shows(cx, "rewind-agents"));

        // The agents it started are listed as going with it.
        sheet.update(cx, |sheet, cx| {
            let mut p = preview(None);
            p.agents = vec![agent("scene", true, None)];
            sheet.stage = Stage::Review {
                preview: Box::new(p),
                error: None,
            };
            cx.notify();
        });
        frames(cx);
        assert!(shows(cx, "rewind-agents"));
        assert!(shows(cx, "rewind-confirm"));

        // Nor with no preview at all.
        sheet.update(cx, |sheet, cx| {
            sheet.stage = Stage::Unavailable("It can't be rewound: gone".into());
            cx.notify();
        });
        frames(cx);
        assert!(!shows(cx, "rewind-removed"));
        assert!(!shows(cx, "rewind-confirm"));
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
}
