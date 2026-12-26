//! Signing in to the session's agent from the chat: a Sign in button
//! where the chat says the agent is signed out, and `/login` typed in the
//! composer. Each asks the host to run the agent's own interactive
//! sign-in ([`SignIn`]) in a popup, in the session's directory, with its
//! profile's accounts; once that ends, chasmd checks again which agents
//! can run.
//!
//! Agents' own `/login` is part of their terminal interface, which Chasm
//! doesn't run, so `/login` is Chasm's unless the agent lists a `login`
//! command of its own.

use chasm_model::{AgentCommand, CommandKind, Harness};
use gpui::{App, Context, SharedString, Stateful, prelude::*};

use super::{ChatView, Mode, SignIn, ui};

/// The command that signs in to the session's agent.
const TOKEN: &str = "/login";

/// Whether `draft` is `/login` alone.
pub(super) fn typed(draft: &str) -> bool {
    draft.trim() == TOKEN
}

/// Whether `typed`, a `/word`, is Chasm's `/login`, for an agent that
/// lists `commands`.
pub(super) fn is_command(typed: &str, commands: &[AgentCommand]) -> bool {
    typed == TOKEN && !agent_has_login(commands)
}

fn agent_has_login(commands: &[AgentCommand]) -> bool {
    commands
        .iter()
        .any(|c| c.kind == CommandKind::Command && c.name == "login")
}

/// What the completion menu lists besides the agent's commands while
/// `draft` is a lone `/word`: `/login`, unless the agent has its own.
pub(super) fn commands(
    harness: Harness,
    commands: &[AgentCommand],
    draft: &str,
) -> Vec<AgentCommand> {
    let lone = draft.starts_with('/') && !draft.contains(char::is_whitespace);
    if !lone || agent_has_login(commands) {
        return Vec::new();
    }
    vec![AgentCommand {
        kind: CommandKind::Command,
        name: TOKEN.trim_start_matches('/').to_owned(),
        description: Some(format!(
            "Sign in to {} in a terminal",
            harness.display_name()
        )),
        argument_hint: None,
        source: None,
    }]
}

impl ChatView {
    /// Whether `draft` is Chasm's `/login` for this session's agent.
    pub(super) fn login_typed(&self, draft: &str, cx: &App) -> bool {
        typed(draft) && !agent_has_login(&self.prompt_commands(cx).cloned().collect::<Vec<_>>())
    }

    /// Signs in to the agent if the draft is `/login`, clearing the
    /// draft. Whether it was.
    pub(super) fn send_login(&mut self, cx: &mut Context<Self>) -> bool {
        let text = self.draft_text(cx);
        if !self.login_typed(&text, cx) {
            return false;
        }
        let session = self.session;
        if !self.sign_in(self.harness(), cx) {
            self.actions.update(cx, |a, cx| {
                a.set_notice(
                    session,
                    "This session has no directory to sign in from".to_owned(),
                    cx,
                )
            });
            return true;
        }
        self.actions.update(cx, |a, cx| a.edited(session, "", cx));
        self.editor.update(cx, |e, cx| e.set_text("", cx));
        true
    }

    /// Asks the host to sign in to `harness` in the session's directory.
    /// Whether the session has one to do it in.
    pub(super) fn sign_in(&mut self, harness: Harness, cx: &mut Context<Self>) -> bool {
        let Some(facts) = &self.facts else {
            return false;
        };
        let Some((worktree, _)) = facts.worktree.clone() else {
            return false;
        };
        let on_server = !self.hub.read(cx).host().is_local();
        let command = crate::harness::sign_in_command(&facts.harnesses, harness, on_server);
        cx.emit(SignIn {
            worktree,
            cwd: facts.cwd.clone(),
            harness,
            command,
        });
        true
    }

    /// Whether the chat can ask to sign in now: it is the active one and
    /// chasmd takes actions.
    pub(super) fn can_sign_in(&self, cx: &App) -> bool {
        self.mode == Mode::Active
            && self.hub.read(cx).state().can_act()
            && self.facts.as_ref().is_some_and(|f| f.worktree.is_some())
    }

    /// A button that signs in to `harness`: a card's with `tone`, else
    /// one of text.
    pub(super) fn sign_in_button(
        &self,
        id: impl Into<SharedString>,
        harness: Harness,
        tone: Option<ui::Tone>,
        cx: &Context<Self>,
    ) -> Stateful<gpui::Div> {
        let enabled = self.can_sign_in(cx);
        let label = format!("Sign in to {}", crate::harness::short_name(harness));
        let button = match tone {
            Some(tone) => ui::button(id, label, tone, enabled),
            None => ui::text_button(id, label, enabled),
        };
        button.when(enabled, |b| {
            b.on_click(cx.listener(move |this, _, _, cx| {
                this.sign_in(harness, cx);
            }))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chasm_model::CommandSource;

    fn command(name: &str) -> AgentCommand {
        AgentCommand {
            kind: CommandKind::Command,
            name: name.into(),
            description: None,
            argument_hint: None,
            source: Some(CommandSource::BuiltIn),
        }
    }

    #[test]
    fn login_is_chasms_unless_the_agent_lists_its_own() {
        assert!(typed("/login"));
        assert!(typed("  /login\n"));
        assert!(!typed("/login now"));
        assert!(!typed("/logins"));
        let claude = [command("reload-plugins"), command("compact")];
        assert!(is_command("/login", &claude));
        assert!(!is_command("/login", &[command("login")]));
        let offered = commands(Harness::Claude, &claude, "/lo");
        assert_eq!(offered.len(), 1);
        assert_eq!(offered[0].name, "login");
        assert_eq!(
            offered[0].description.as_deref(),
            Some("Sign in to Claude Code in a terminal")
        );
        assert!(commands(Harness::Claude, &[command("login")], "/lo").is_empty());
        assert!(commands(Harness::Claude, &claude, "/login now").is_empty());
    }
}
