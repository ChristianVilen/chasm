//! How the app shows and picks harnesses: their marks, names, which one a
//! new session starts with, and why one can't run.

use chasm_model::Harness;
use chasm_protocol::{Availability, HarnessRow, ProjectId};
use gpui::{AnyElement, IntoElement, ParentElement, Rgba, Styled, img};

use crate::icons::{Icon, icon};
use crate::sidebar::model::SidebarModel;
use crate::style;

/// The harnesses a new session can run, in the order the chooser shows
/// them without `agents.order`.
pub const CHOICES: [Harness; 5] = Harness::ALL;

/// The harnesses the choosers offer, in their order: `order`, which is
/// `agents.order`, else [`CHOICES`].
pub fn offered(order: Option<&[Harness]>) -> &[Harness] {
    order.unwrap_or(&CHOICES)
}

/// The name a transcript or a session's fallback title uses.
pub fn short_name(harness: Harness) -> &'static str {
    match harness {
        Harness::Claude => "Claude",
        other => other.display_name(),
    }
}

/// The harness's mark in a `slot` square. Claude's and Antigravity's
/// keep their colours, at `opacity`; the others are drawn in `tone`.
/// Each sits a little inside the slot, as its own shape needs.
pub fn mark(harness: Harness, slot: gpui::Rems, tone: Rgba, opacity: f32) -> AnyElement {
    draw_mark(harness, slot, tone, opacity)
}

fn draw_mark(harness: Harness, slot: gpui::Rems, tone: Rgba, opacity: f32) -> AnyElement {
    let inner = || {
        gpui::div()
            .flex_none()
            .size(slot)
            .flex()
            .items_center()
            .justify_center()
    };
    match harness {
        Harness::Claude => icon(Icon::Claude, slot)
            .text_color(style::alpha(style::claude(), opacity))
            .into_any_element(),
        Harness::Agy => inner()
            .child(
                img(Icon::Agy.path())
                    .size(slot * (13. / 14.))
                    .opacity(opacity),
            )
            .into_any_element(),
        Harness::OpenCode => icon(Icon::OpenCode, slot)
            .text_color(tone)
            .into_any_element(),
        Harness::Pi => inner()
            .child(icon(Icon::Pi, slot * 12. / 14.).text_color(tone))
            .into_any_element(),
        Harness::Codex => inner()
            .child(icon(Icon::Codex, slot * 13. / 14.).text_color(tone))
            .into_any_element(),
    }
}

/// Whether chasmd can start `harness`'s agents, as `rows` from its
/// `DaemonRow` say. Claude's can run until chasmd says otherwise; no other
/// can before it says.
pub fn availability(rows: &[HarnessRow], harness: Harness) -> Availability {
    rows.iter().find(|h| h.harness == harness).map_or(
        if harness == Harness::Claude {
            Availability::Ready {}
        } else {
            Availability::Missing {
                path: String::new(),
            }
        },
        |h| h.availability.clone(),
    )
}

/// The harnesses a new session falls back through, in order, when its
/// project's last one can't run.
pub use chasm_protocol::pane::FALLBACKS;

/// What a new session runs, as `rows` say what its profile can start:
/// `last`, its project's last harness, if `order` offers it and it can
/// run, else the first offered that can, else the first of [`FALLBACKS`]
/// that can, else Claude Code, which its blank chat then says how to set
/// up. The second is `last` when it falls back from it because it can't
/// run.
pub fn pick(
    rows: &[HarnessRow],
    last: Option<Harness>,
    order: Option<&[Harness]>,
) -> (Harness, Option<Harness>) {
    let ready = |h: Harness| availability(rows, h).ready();
    let first = chasm_protocol::pane::ready_harness(last, order, ready).unwrap_or(Harness::Claude);
    let offered = |h: &Harness| offered(order).contains(h);
    (first, last.filter(|h| *h != first && offered(h)))
}

/// What a new session in `project` runs, by [`pick`], with what its
/// profile can start: the project's, or with none chosen yet the one
/// `model` shows, among those `order` offers.
pub fn default_for(
    model: &SidebarModel,
    project: Option<&ProjectId>,
    order: Option<&[Harness]>,
) -> Harness {
    let group = project.and_then(|id| model.projects.iter().find(|p| p.id == *id));
    let rows = (group.and_then(|p| p.profile.as_deref()))
        .and_then(|id| model.profile(id))
        .map_or(&model.harnesses, |p| &p.harnesses);
    pick(rows, group.and_then(|p| p.last_harness), order).0
}

/// The harness ⇧⇥ moves to from `current`: the next `order` offers, in
/// order and wrapping round, that `ready` says can run, or the first that
/// can when `current` isn't offered; `None` when no other can.
pub fn next_choice(
    current: Harness,
    order: Option<&[Harness]>,
    ready: impl Fn(Harness) -> bool,
) -> Option<Harness> {
    let choices = offered(order);
    let Some(at) = choices.iter().position(|h| *h == current) else {
        return choices.iter().copied().find(|h| ready(*h));
    };
    (1..choices.len())
        .map(|d| choices[(at + d) % choices.len()])
        .find(|h| ready(*h))
}

/// Why `harness` can't run, and what fixes it; `None` if it can.
pub fn unavailable(harness: Harness, availability: &Availability) -> Option<(String, String)> {
    let name = harness.as_str();
    let install = match harness {
        Harness::OpenCode => "Install OpenCode 2.x",
        Harness::Agy => "Install the Antigravity CLI",
        _ => "Install it",
    };
    Some(match availability {
        Availability::Ready {} => return None,
        Availability::Missing { .. } => (format!("{name} isn't installed"), install.to_owned()),
        Availability::Unavailable { reason } => (reason.clone(), String::new()),
        Availability::SignedOut { .. } => (
            format!("{name} isn't signed in"),
            "Sign in to it".to_owned(),
        ),
    })
}

/// What an agent's row says once `harness` ended its turn signed out. A
/// Claude process can say so while its profile is signed in, so that is
/// put as what it said.
pub fn signed_out_label(harness: Harness) -> String {
    let name = short_name(harness);
    match harness {
        Harness::Claude => format!("{name} said it was signed out"),
        _ => format!("Not signed in to {name}"),
    }
}

/// What Chasm stops `harness`'s process to start it again for: a new
/// approvals mode where the agent takes one only at launch, else a login
/// the process couldn't use.
pub fn restarted_to(harness: Harness) -> &'static str {
    match harness.approvals_require_restart() {
        true => "apply a new approvals mode",
        false => "pick up its sign-in",
    }
}

/// The command that signs in to `harness` in a terminal, as chasmd names
/// it in `rows`, else its plain command on `PATH`. `on_server` if the
/// terminal is on a server, whose browser the user doesn't see.
pub fn sign_in_command(rows: &[HarnessRow], harness: Harness, on_server: bool) -> String {
    let command = (rows.iter())
        .find(|r| r.harness == harness && !r.sign_in.is_empty())
        .map(|r| r.sign_in.clone())
        .unwrap_or_else(|| harness.sign_in_command(harness.as_str()));
    match harness {
        // `codex login` waits for a browser to come back to a port of its
        // own machine. This prints a link and a code to enter instead.
        Harness::Codex if on_server => format!("{command} --device-auth"),
        _ => command,
    }
}

/// The command its maker gives to install `harness` on macOS and Linux.
pub fn install_command(harness: Harness) -> &'static str {
    match harness {
        Harness::Claude => "curl -fsSL https://claude.ai/install.sh | bash",
        Harness::Codex => "curl -fsSL https://chatgpt.com/codex/install.sh | sh",
        Harness::Pi => "curl -fsSL https://pi.dev/install.sh | sh",
        Harness::Agy => "curl -fsSL https://antigravity.google/cli/install.sh | bash",
        Harness::OpenCode => "curl -fsSL https://opencode.ai/v2/install | bash",
    }
}

/// Its maker's instructions to install `harness`.
pub fn install_guide(harness: Harness) -> &'static str {
    match harness {
        Harness::Claude => "https://code.claude.com/docs/en/setup",
        Harness::Codex => "https://github.com/openai/codex",
        Harness::Pi => "https://pi.dev",
        Harness::Agy => "https://antigravity.google/docs/cli/getting-started",
        Harness::OpenCode => "https://opencode.ai/docs",
    }
}

/// A command for any POSIX or fish shell that shows `command` as typed at
/// a prompt and runs it once the user presses Enter. It fails if any part
/// of a pipeline does, where there is a bash to tell: a download that
/// failed would otherwise pass for an install.
pub fn typed_in(command: &str) -> String {
    const SCRIPT: &str = r#"printf "Press Enter to run this, or Ctrl-C to cancel.\n\n\$ %s" "$1"
stty -echo 2>/dev/null
read -r _ || exit 130
stty echo 2>/dev/null
printf "\n\n"
if command -v bash >/dev/null 2>&1; then exec bash -o pipefail -c "$1"; fi
exec sh -c "$1""#;
    debug_assert!(!command.contains(['\'', '\\']), "{command}");
    format!("sh -c '{SCRIPT}' sh '{command}'")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_signs_in_with_a_device_code_on_a_server_only() {
        let rows = [HarnessRow {
            harness: Harness::Codex,
            availability: Availability::SignedOut {},
            sign_in: "/opt/bin/codex login".into(),
        }];
        let command = |rows, harness, on_server| sign_in_command(rows, harness, on_server);
        assert_eq!(
            command(&rows, Harness::Codex, false),
            "/opt/bin/codex login"
        );
        assert_eq!(
            command(&rows, Harness::Codex, true),
            "/opt/bin/codex login --device-auth"
        );
        assert_eq!(
            command(&[], Harness::Codex, true),
            "codex login --device-auth"
        );
        assert_eq!(command(&[], Harness::Claude, true), "claude auth login");
    }

    #[test]
    fn a_new_session_starts_its_project_s_last_harness_or_the_first_that_can_run() {
        let rows = |ready: &[Harness]| -> Vec<HarnessRow> {
            (Harness::ALL.into_iter())
                .map(|harness| HarnessRow {
                    harness,
                    availability: match ready.contains(&harness) {
                        true => Availability::Ready {},
                        false => Availability::Missing {
                            path: String::new(),
                        },
                    },
                    sign_in: String::new(),
                })
                .collect()
        };
        let all = rows(&Harness::ALL);
        assert_eq!(pick(&all, Some(Harness::Pi), None), (Harness::Pi, None));
        assert_eq!(pick(&all, None, None), (Harness::Claude, None));
        // Only Codex is installed: not Claude, which can't run.
        let codex = rows(&[Harness::Codex]);
        assert_eq!(pick(&codex, None, None), (Harness::Codex, None));
        assert_eq!(
            pick(&codex, Some(Harness::Pi), None),
            (Harness::Codex, Some(Harness::Pi))
        );
        // Codex before Pi before Antigravity.
        let late = rows(&[Harness::Agy, Harness::Pi]);
        assert_eq!(pick(&late, None, None), (Harness::Pi, None));
        // Nothing can run: Claude, which says how to set one up.
        let none = rows(&[]);
        assert_eq!(pick(&none, None, None), (Harness::Claude, None));
        assert_eq!(
            pick(&none, Some(Harness::Codex), None),
            (Harness::Claude, Some(Harness::Codex))
        );
        // Before chasmd reports, Claude's can run.
        assert_eq!(pick(&[], None, None), (Harness::Claude, None));
    }

    #[test]
    fn shift_tab_steps_through_the_harnesses_that_can_run() {
        let all = |_| true;
        assert_eq!(next_choice(Harness::Claude, None, all), Some(Harness::Pi));
        assert_eq!(next_choice(Harness::Pi, None, all), Some(Harness::Agy));
        assert_eq!(next_choice(Harness::Agy, None, all), Some(Harness::Codex));
        assert_eq!(
            next_choice(Harness::Codex, None, all),
            Some(Harness::OpenCode)
        );
        assert_eq!(
            next_choice(Harness::OpenCode, None, all),
            Some(Harness::Claude)
        );
        // One that can't run is skipped.
        let no_agy = |h| h != Harness::Agy;
        assert_eq!(next_choice(Harness::Pi, None, no_agy), Some(Harness::Codex));
        let no_pi = |h| h != Harness::Pi;
        assert_eq!(
            next_choice(Harness::Claude, None, no_pi),
            Some(Harness::Agy)
        );
        // Nothing else can run.
        let only_claude = |h| h == Harness::Claude;
        assert_eq!(next_choice(Harness::Claude, None, only_claude), None);
        assert_eq!(
            next_choice(Harness::Codex, None, only_claude),
            Some(Harness::Claude)
        );
    }

    #[test]
    fn agents_order_sets_what_is_offered_and_picked_first() {
        let rows = |ready: &[Harness]| -> Vec<HarnessRow> {
            (Harness::ALL.into_iter())
                .map(|harness| HarnessRow {
                    harness,
                    availability: match ready.contains(&harness) {
                        true => Availability::Ready {},
                        false => Availability::Missing {
                            path: String::new(),
                        },
                    },
                    sign_in: String::new(),
                })
                .collect()
        };
        let order: &[Harness] = &[Harness::Codex, Harness::Claude, Harness::Pi];
        let all = |_| true;
        // ⇧⇥ follows the order and skips Antigravity, which it leaves out.
        assert_eq!(
            next_choice(Harness::Codex, Some(order), all),
            Some(Harness::Claude)
        );
        assert_eq!(
            next_choice(Harness::Pi, Some(order), all),
            Some(Harness::Codex)
        );
        // From a hidden harness, to the first offered.
        assert_eq!(
            next_choice(Harness::Agy, Some(order), all),
            Some(Harness::Codex)
        );
        let every = rows(&Harness::ALL);
        // Without a last harness, the first offered.
        assert_eq!(pick(&every, None, Some(order)), (Harness::Codex, None));
        // An offered last harness still wins.
        assert_eq!(
            pick(&every, Some(Harness::Pi), Some(order)),
            (Harness::Pi, None)
        );
        // A hidden last harness gives way, without a note that it can't run.
        assert_eq!(
            pick(&every, Some(Harness::Agy), Some(order)),
            (Harness::Codex, None)
        );
        // The first offered that can run.
        let no_codex = rows(&[Harness::Claude, Harness::Agy]);
        assert_eq!(pick(&no_codex, None, Some(order)), (Harness::Claude, None));
        // A hidden harness only when nothing offered can run.
        let only_agy = rows(&[Harness::Agy]);
        assert_eq!(pick(&only_agy, None, Some(order)), (Harness::Agy, None));
    }

    /// What `typed_in` prints and whether it succeeds, with `input` typed.
    #[cfg(unix)]
    fn run_typed_in(command: &str, input: &str) -> (String, Option<i32>) {
        use std::io::Write as _;
        use std::process::{Command, Stdio};
        let mut child = Command::new("/bin/sh")
            .args(["-c", &typed_in(command)])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.as_bytes()).unwrap();
        drop(stdin);
        let out = child.wait_with_output().unwrap();
        (String::from_utf8(out.stdout).unwrap(), out.status.code())
    }

    #[cfg(unix)]
    #[test]
    fn a_typed_in_command_shows_and_waits_for_enter() {
        let (out, status) = run_typed_in("echo in | tr a-z A-Z", "");
        assert!(out.ends_with("$ echo in | tr a-z A-Z"), "{out}");
        assert_eq!(status, Some(130), "left without Enter, it is cancelled");
        let (out, status) = run_typed_in("echo in | tr a-z A-Z", "\n");
        assert!(out.ends_with("A-Z\n\nIN\n"), "{out}");
        assert_eq!(status, Some(0));
        // A failed download isn't an install.
        if std::path::Path::new("/bin/bash").exists() {
            assert_ne!(run_typed_in("false | sh", "\n").1, Some(0));
        }
    }

    #[test]
    fn install_commands_can_be_typed_in() {
        for h in Harness::ALL {
            let command = install_command(h);
            assert!(command.starts_with("curl -fsSL https://"), "{command}");
            assert!(typed_in(command).ends_with(&format!("sh '{command}'")));
            assert!(install_guide(h).starts_with("https://"));
        }
    }
}
