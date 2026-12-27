//! The line under a new worktree's fields that says which of the project's
//! `.env` files it starts without, with a way to have an agent set that up.

use std::time::Duration;

use super::*;

/// The project's worktrees should be set up: the host opens a chat for it.
pub struct SetUpWorktrees(pub ProjectId);

impl EventEmitter<SetUpWorktrees> for ChatView {}

/// How long after a change the files are looked for again.
const RECHECK: Duration = Duration::from_secs(2);
/// The files named before the rest are counted.
const NAMED: usize = 2;

/// The `.env` files a new worktree starts without, as chasmd last said.
#[derive(Default)]
pub(super) struct Missing {
    req: Option<FetchId>,
    files: Vec<String>,
    /// A look that waits for changes to settle.
    recheck: Option<gpui::Task<()>>,
}

/// The files the line names, and what it says after them.
fn says(files: &[String]) -> (&[String], String) {
    let named = &files[..files.len().min(NAMED)];
    let more = match files.len() - named.len() {
        0 => String::new(),
        n => format!("and {n} more "),
    };
    (named, format!("{more}won't be copied to the new worktree."))
}

impl ChatView {
    /// Asks chasmd which files a new worktree lacks. The form doesn't wait
    /// for the answer.
    pub(super) fn ask_missing_env(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project_id() else {
            return;
        };
        if self.facts.as_ref().is_some_and(|f| f.env_hint_hidden) {
            return;
        }
        let me = cx.weak_entity();
        let id = self.hub.update(cx, |hub, _| {
            hub.fetch_to(
                FetchReq::MissingEnv { project },
                me,
                Self::missing_env_fetched,
            )
        });
        if let Some(new) = &mut self.launch.new {
            new.missing.req = Some(id);
        }
    }

    fn missing_env_fetched(&mut self, fetched: &Fetched, cx: &mut Context<Self>) {
        let Some(new) = &mut self.launch.new else {
            return;
        };
        if new.missing.req != Some(fetched.req) {
            return;
        }
        new.missing.req = None;
        // What can't be told isn't claimed.
        new.missing.files = match &fetched.body {
            Ok(FetchBody::MissingEnv { files }) => files.clone(),
            _ => Vec::new(),
        };
        cx.notify();
    }

    /// Looks again soon while the line shows, so that it goes once the
    /// project's config brings the files.
    pub(in crate::chat) fn recheck_missing_env(&mut self, cx: &mut Context<Self>) {
        let Some(new) = &mut self.launch.new else {
            return;
        };
        if new.missing.files.is_empty() || new.missing.recheck.is_some() {
            return;
        }
        let wait = cx.background_executor().timer(RECHECK);
        new.missing.recheck = Some(cx.spawn(async move |this, cx| {
            wait.await;
            this.update(cx, |this, cx| {
                if let Some(new) = &mut this.launch.new {
                    new.missing.recheck = None;
                }
                this.ask_missing_env(cx);
            })
            .ok();
        }));
    }

    /// The files to tell of: none where the prompt starts no new worktree
    /// of this project, while a create is on its way, nor once the user hid
    /// the line for the project.
    fn missing_env(&self) -> &[String] {
        match (&self.launch.new, &self.facts) {
            (Some(new), Some(facts))
                if !new.listed && new.op.is_none() && !facts.env_hint_hidden =>
            {
                &new.missing.files
            }
            _ => &[],
        }
    }

    /// Whether the user went from the open form to set worktrees up.
    pub(in crate::chat) fn setting_up_worktrees(&self) -> bool {
        self.launch.setting_up && self.starts_worktree()
    }

    fn hide_env_hint(&mut self, cx: &mut Context<Self>) {
        if let Some(project) = self.project_id()
            && self.hub.read(cx).state().can_act()
        {
            self.hub
                .update(cx, |hub, _| hub.act(Action::HideEnvHint { project }));
        }
    }

    /// Says which files the new worktree starts without.
    pub(in crate::chat) fn env_hint(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let files = self.missing_env();
        if files.is_empty() {
            return None;
        }
        let (named, rest) = says(files);
        let last = named.len() - 1;
        let words = |text: SharedString| div().min_w_0().child(text);
        let mut says = Vec::new();
        for (i, file) in named.iter().enumerate() {
            if i > 0 && i == last && files.len() == named.len() {
                says.push(words("and".into()).into_any_element());
            }
            // A comma belongs to the name before it.
            let comma = i < last && files.len() > named.len();
            says.push(
                div()
                    .min_w_0()
                    .flex()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(style::text2())
                            .child(SharedString::from(file.clone()))
                            .ty(style::ty::CAPTION.mono()),
                    )
                    .when(comma, |d| d.child(","))
                    .into_any_element(),
            );
        }
        // Word by word, so that it wraps as text does around the names.
        for word in rest.split(' ') {
            says.push(words(word.to_owned().into()).into_any_element());
        }
        let project = (self.facts.as_ref())
            .and_then(|f| f.project_name.clone())
            .unwrap_or_else(|| "this project".into());
        Some(
            div()
                .debug_selector(|| "env-hint".into())
                .flex()
                .items_center()
                .gap(style::space::S8)
                .pl(style::space::S14)
                .pr(style::space::S8)
                .py(style::space::S4)
                .border_b_1()
                .border_color(style::border())
                .ty(style::ty::CAPTION)
                .text_color(style::muted())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_x(style::space::S4)
                        .children(says)
                        .child(
                            div()
                                .id("env-hint-set-up")
                                .debug_selector(|| "env-hint-set-up".into())
                                .flex_none()
                                .cursor_pointer()
                                .text_color(style::accent())
                                .hover(|s| s.underline())
                                .child("Set up worktrees…")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(project) = this.project_id() {
                                        this.launch.setting_up = true;
                                        cx.emit(SetUpWorktrees(project));
                                    }
                                })),
                        ),
                )
                .child(
                    div()
                        .id("env-hint-hide")
                        .debug_selector(|| "env-hint-hide".into())
                        .flex_none()
                        .size(style::r(20.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(style::radius::R5)
                        .cursor_pointer()
                        .hover(|s| s.bg(style::hover()))
                        .tooltip_beside(move |_, cx| {
                            crate::tooltip::text(format!("Don't show this for {project} again"), cx)
                        })
                        .child(icon(Icon::X, style::icon::I10).text_color(style::faint()))
                        .on_click(cx.listener(|this, _, _, cx| this.hide_env_hint(cx))),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::tests::{asked, facts, live};

    #[test]
    fn the_line_names_two_files_and_counts_the_rest() {
        let files = |n: usize| (0..n).map(|i| format!(".env.{i}")).collect::<Vec<_>>();
        let whole = |n| {
            let files = files(n);
            let (named, rest) = says(&files);
            (named.len(), rest)
        };
        let rest = "won't be copied to the new worktree.";
        assert_eq!(whole(1), (1, rest.to_owned()));
        assert_eq!(whole(2), (2, rest.to_owned()));
        assert_eq!(whole(5), (2, format!("and 3 more {rest}")));
    }

    #[gpui::test]
    fn the_line_follows_the_project_and_leaves_the_draft(cx: &mut gpui::TestAppContext) {
        let (chat, cx) = asked(cx, live(1, ""));
        let set_up = std::rc::Rc::new(std::cell::Cell::new(0));
        cx.update(|_, cx| {
            let set_up = set_up.clone();
            cx.subscribe(&chat, move |_, _: &SetUpWorktrees, _| {
                set_up.set(set_up.get() + 1)
            })
            .detach();
        });
        let answer = |chat: &mut ChatView, files: &[&str], cx: &mut Context<ChatView>| {
            let req = chat.launch.new.as_ref().unwrap().missing.req.unwrap();
            let files = files.iter().map(|f| f.to_string()).collect();
            let body = Ok(FetchBody::MissingEnv { files });
            chat.missing_env_fetched(&Fetched { req, body }, cx);
        };
        chat.update(cx, |chat, cx| {
            let mut session = facts(Harness::Claude, "/repo".into());
            session.blank = true;
            session.project = Some(ProjectId("p".into()));
            session.place = Some(Place::Main);
            chat.facts = Some(session);
            let session = chat.session;
            chat.actions
                .update(cx, |a, cx| a.edited(session, "Fix the login", cx));
            assert!(chat.toggle_new_worktree(cx));
            // Nothing is claimed before chasmd says.
            assert!(chat.missing_env().is_empty());
            answer(chat, &[".env.local"], cx);
            assert_eq!(chat.missing_env(), [".env.local"]);
            // Any other way out of the chat closes the form.
            assert!(chat.answers_to_leave(cx).is_none());
        });
        cx.run_until_parked();
        let link = cx.debug_bounds("env-hint-set-up").expect("the link shows");
        cx.simulate_click(link.center(), gpui::Modifiers::default());
        assert_eq!(set_up.get(), 1);
        chat.update(cx, |chat, cx| {
            assert_eq!(chat.draft_text(cx), "Fix the login");
            assert!(chat.starts_worktree());
            assert!(chat.answers_to_leave(cx).is_some());
            // Set up meanwhile: the next look finds nothing missing.
            chat.recheck_missing_env(cx);
        });
        cx.executor().advance_clock(RECHECK);
        cx.run_until_parked();
        chat.update(cx, |chat, cx| {
            answer(chat, &[], cx);
            assert!(chat.missing_env().is_empty());
            chat.ask_missing_env(cx);
            answer(chat, &[".env"], cx);
        });
        cx.run_until_parked();
        let hide = cx.debug_bounds("env-hint-hide").expect("the button shows");
        cx.simulate_click(hide.center(), gpui::Modifiers::default());
        let acted = cx.update(|_, cx| crate::sync::SyncHub::global(cx).read(cx).acted().to_vec());
        assert!(matches!(
            acted.last().map(|(_, a)| a),
            Some(Action::HideEnvHint { .. })
        ));
        chat.update(cx, |chat, cx| {
            chat.facts.as_mut().unwrap().env_hint_hidden = true;
            assert!(chat.missing_env().is_empty());
            // Nor is it asked for in the next form.
            assert!(chat.toggle_new_worktree(cx));
            assert!(chat.toggle_new_worktree(cx));
            assert!(chat.launch.new.as_ref().unwrap().missing.req.is_none());
        });
    }
}
