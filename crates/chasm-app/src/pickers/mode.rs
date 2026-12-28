//! The permission mode picker: the choices of its menu, and their names.

use chasm_model::{AgentMode, Harness};
use chasm_protocol::Preset;
use chasm_ui::menu::MenuItem;

use super::{Menu, item};

pub(crate) const MENU: Menu = Menu {
    id: "agent-mode-menu",
    filter: Some("Filter modes"),
    described: None,
    below: false,
};

/// The heading over the modes.
pub(crate) const HEADING: &str = "Mode";

/// The mode new sessions of `harness` start in, without
/// `agents.default_mode` or the agent's own settings: a harness with a
/// choice of approval modes skips approvals.
pub(crate) fn baseline(harness: Harness) -> AgentMode {
    match harness.caps().approvals_mode {
        true => AgentMode::Bypass,
        false => AgentMode::Default,
    }
}

/// The mode new sessions of `harness` start in: the one `configured` as
/// `agents.default_mode`, else the agent's `own` default for the project,
/// else the baseline; `None` when the agent's default is one Chasm doesn't
/// offer.
pub(crate) fn starts_in(
    harness: Harness,
    configured: Option<AgentMode>,
    own: Option<&Preset>,
) -> Option<AgentMode> {
    if configured.is_some() {
        return configured;
    }
    let baseline = baseline(harness);
    match own {
        Some(own) if baseline != AgentMode::Bypass => AgentMode::parse(own.value()),
        _ => Some(baseline),
    }
}

/// The menu's rows, one for each mode of `harness`: `detail` is the word
/// beside a mode, `action` what choosing it does. With `auto_unavailable`,
/// auto mode can't be chosen and says why.
pub(crate) fn items<A>(
    harness: Harness,
    checked: Option<AgentMode>,
    auto_unavailable: Option<&str>,
    detail: impl Fn(AgentMode) -> Option<String>,
    action: impl Fn(AgentMode) -> A,
) -> Vec<MenuItem<A>> {
    harness
        .modes()
        .iter()
        .map(|&m| {
            let mut item = item(
                mode_label(m).into(),
                Some(mode_subtitle(harness, m)),
                Some(m) == checked,
                action(m),
            );
            if m == AgentMode::Auto
                && let Some(reason) = auto_unavailable
            {
                item.enabled = false;
                item.subtitle = Some(reason.to_owned().into());
            }
            item.detail = detail(m).map(Into::into);
            item
        })
        .collect()
}

pub(crate) fn mode_label(mode: AgentMode) -> &'static str {
    match mode {
        AgentMode::Default => "Default mode",
        AgentMode::AcceptEdits => "Accept edits",
        AgentMode::Plan => "Plan mode",
        AgentMode::Auto => "Auto mode",
        AgentMode::Bypass => "Bypass permissions",
    }
}

pub(crate) fn mode_subtitle(harness: Harness, mode: AgentMode) -> &'static str {
    let codex = harness == Harness::Codex;
    match mode {
        AgentMode::Default if harness == Harness::OpenCode => {
            "Build uses OpenCode’s configured permissions"
        }
        AgentMode::Plan if harness == Harness::OpenCode => {
            "Explore the project with OpenCode’s Plan agent"
        }
        AgentMode::Default if codex => "Reads in a sandbox and asks before anything else",
        AgentMode::Default => "Works as its approvals say",
        AgentMode::AcceptEdits if codex => "Edits the workspace without asking",
        AgentMode::AcceptEdits => "Makes edits without asking",
        AgentMode::Plan => "Plans without changing anything, then asks to go on",
        AgentMode::Auto if codex => "Edits the workspace; Codex reviews anything beyond it",
        AgentMode::Auto => "Claude reviews tool calls and may ask you",
        AgentMode::Bypass => "Runs every tool without asking",
    }
}
