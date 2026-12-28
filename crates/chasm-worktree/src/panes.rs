//! Native panes split earlier panes in a single tab. During Workmux import,
//! translate legacy commands and geometry once into explicit pane kinds.

use serde::{Deserialize, Serialize};

/// What a pane shows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PaneKind {
    /// The worktree's agent session.
    Agent,
    /// An interactive shell.
    Shell,
    /// A shell running this command first.
    Command(String),
}

/// How a pane splits an earlier one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SplitOf {
    /// The index of the pane it splits.
    pub target: usize,
    /// Side by side, else one above the other.
    pub left_right: bool,
    /// The split pane's share, in permille, of the space they share; the
    /// new pane is after it, right or below.
    pub first_permille: u16,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutPane {
    pub kind: PaneKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// `None` for the first pane only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split: Option<SplitOf>,
}

/// A tab of panes, in the order they are made.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneLayout {
    pub panes: Vec<LayoutPane>,
    /// The index of the pane selected.
    pub focus: usize,
    /// The selected pane fills the tab.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub zoom: bool,
}

impl PaneLayout {
    /// The index of the pane showing the agent, if one does.
    pub fn agent(&self) -> Option<usize> {
        self.panes.iter().position(|p| p.kind == PaneKind::Agent)
    }

    /// Whether this is just the agent alone, which a new session's own tab
    /// already is.
    pub fn is_agent_alone(&self) -> bool {
        self.panes.len() == 1 && self.panes[0].kind == PaneKind::Agent
    }
}

pub fn native(panes: &[chasm_config::worktree::Pane]) -> Option<PaneLayout> {
    if panes.is_empty() {
        return None;
    }

    let mut out = Vec::with_capacity(panes.len());
    for (i, pane) in panes.iter().enumerate() {
        let kind = match pane.kind {
            chasm_config::worktree::PaneKind::Agent => PaneKind::Agent,
            chasm_config::worktree::PaneKind::Terminal => pane
                .command
                .clone()
                .map(PaneKind::Command)
                .unwrap_or(PaneKind::Shell),
        };
        let split = (i > 0).then(|| SplitOf {
            target: pane.target.unwrap_or(i - 1),
            left_right: pane.split != Some(chasm_config::worktree::Split::Down),
            first_permille: (100 - u16::from(pane.percent.unwrap_or(50))) * 10,
        });
        out.push(LayoutPane {
            kind,
            name: pane.name.clone(),
            split,
        });
    }
    let zoomed = panes.iter().position(|p| p.zoom);
    let focus = zoomed
        .or_else(|| panes.iter().position(|p| p.focus))
        .or_else(|| out.iter().position(|p| p.kind == PaneKind::Agent))
        .unwrap_or(0);
    Some(PaneLayout {
        panes: out,
        focus,
        zoom: zoomed.is_some(),
    })
}

/// The shell command a [`PaneKind::Command`] pane runs: the command, then
/// the user's login shell in its place, so the pane stays usable after it
/// ends, as a tmux pane workmux typed it into does. The terminal runs it
/// with the login shell's `-c` and sets `SHELL`.
pub fn interactive(command: &str) -> String {
    format!("{command}{}", chasm_config::worktree::THEN_SHELL)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workmux::parse;

    fn layout(panes: &[crate::workmux::Pane], agent: Option<&str>) -> Option<PaneLayout> {
        native(&crate::workmux::translate_panes(panes, agent, &mut vec![]))
    }
    fn of(yaml: &str) -> PaneLayout {
        let raw = parse(yaml).unwrap();
        layout(&raw.panes.unwrap(), raw.agent.as_deref()).unwrap()
    }

    #[test]
    fn a_lone_agent_is_the_session_alone() {
        let l = of("panes:\n  - command: <agent>\n    focus: true\n");
        assert!(l.is_agent_alone());
        assert_eq!(l.focus, 0);
        assert!(layout(&[], None).is_none());
    }

    #[test]
    fn splits_keep_direction_target_and_the_new_panes_share() {
        let l = of(
            "panes:\n  - command: nvim .\n  - command: pnpm dev\n    split: horizontal\n    \
             percentage: 60\n  - command: claude\n    split: vertical\n    focus: true\n    \
             percentage: 70\n  - split: vertical\n    target: 0\n    size: 10\n",
        );
        assert_eq!(l.panes[0].kind, PaneKind::Command("nvim .".into()));
        assert_eq!(l.panes[0].split, None);
        assert_eq!(
            l.panes[1].split,
            Some(SplitOf {
                target: 0,
                left_right: true,
                first_permille: 400
            })
        );
        assert_eq!(l.panes[2].kind, PaneKind::Agent);
        assert_eq!(
            l.panes[2].split,
            Some(SplitOf {
                target: 1,
                left_right: false,
                first_permille: 300
            })
        );
        assert_eq!(l.panes[3].kind, PaneKind::Shell);
        assert_eq!(
            l.panes[3].split,
            Some(SplitOf {
                target: 0,
                left_right: false,
                first_permille: 500
            })
        );
        assert_eq!(l.focus, 2);
        assert!(!l.zoom);
    }

    #[test]
    fn the_configured_agent_and_only_the_first_agent_pane_are_the_session() {
        let l = of(
            "agent: luna --quiet\npanes:\n  - command: luna --fast\n  - command: <agent>\n    \
             split: horizontal\n  - command: claude\n    split: vertical\n    zoom: true\n",
        );
        assert_eq!(l.agent(), Some(0));
        assert_eq!(l.panes[1].kind, PaneKind::Shell);
        assert_eq!(l.panes[2].kind, PaneKind::Shell);
        assert_eq!((l.focus, l.zoom), (2, true));
    }
}
