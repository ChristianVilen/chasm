//! What an agent's banner says, decided without GPUI.
//!
//! The title is the session's title. The subtitle places it: project,
//! worktree branch and, where several profiles are configured, a profile
//! other than the default. The body says what happened: the start of the
//! reply a finished turn ended with, the call an approval waits on, the
//! question asked, why the agent stopped, or what a watch found. Banners
//! of one project share a thread, so the system stacks them together.

use std::collections::HashMap;

use chasm_protocol::{AttentionReason, Key, PeekPreview, Row, SessionSummary};
use chasm_ui::notify::Content;

use crate::sidebar::limit::Limit;

/// Characters of a title at most.
const TITLE_CHARS: usize = 80;
/// Characters of a body at most: about two lines of a banner.
const BODY_CHARS: usize = 160;
/// What joins the subtitle's parts.
const SEPARATOR: &str = " · ";

/// The banner for `row`, drawing attention for `reason`. `preview` is the
/// session's peek ([`chasm_protocol::FetchReq::Peek`]), when it came.
#[cfg(test)]
pub fn content(
    row: &SessionSummary,
    rows: &HashMap<Key, Row>,
    reason: &AttentionReason,
    preview: Option<&PeekPreview>,
) -> Content {
    content_for_host(row, rows, reason, preview, None, None)
}

/// Same as [`content`], prepending `host_label` to the subtitle and scoping
/// the notification thread when multi-host mode or a remote host is active.
pub fn content_for_host(
    row: &SessionSummary,
    rows: &HashMap<Key, Row>,
    reason: &AttentionReason,
    preview: Option<&PeekPreview>,
    host_label: Option<&str>,
    host_thread_id: Option<&str>,
) -> Content {
    let project = project_name(row, rows);
    let title = row
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(|t| clip(t, TITLE_CHARS));
    let mut subtitle = Vec::new();
    if let Some(host) = host_label.map(str::trim).filter(|h| !h.is_empty()) {
        subtitle.push(host.to_owned());
    }
    if title.is_some()
        && let Some(project) = &project
    {
        subtitle.push(project.clone());
    }
    subtitle.extend(worktree_label(row, rows));
    subtitle.extend(profile_label(row, rows));
    let thread_base = match &row.project {
        Some(project) => format!("project:{}", project.0),
        None => format!("session:{}", row.id),
    };
    Content {
        title: title.or(project).unwrap_or_else(|| "Chasm".to_owned()),
        subtitle: subtitle.join(SEPARATOR),
        body: body(row, reason, preview),
        thread: host_thread(host_thread_id, thread_base),
    }
}

/// `thread` as host `id`'s own, so that banners of two hosts never stack
/// together.
pub fn host_thread(id: Option<&str>, thread: String) -> String {
    match id {
        Some(id) => format!("host:{id}:{thread}"),
        None => thread,
    }
}

/// What the banner tells of `reason`.
fn body(row: &SessionSummary, reason: &AttentionReason, preview: Option<&PeekPreview>) -> String {
    let with = |lead: &str, detail: Option<&str>| match detail.map(str::trim) {
        Some(detail) if !detail.is_empty() => clip(&format!("{lead}: {detail}"), BODY_CHARS),
        _ => lead.to_owned(),
    };
    match reason {
        AttentionReason::TurnCompleted {} => match preview.and_then(|p| p.assistant.as_ref()) {
            Some(reply) => {
                let text = clip(&reply.text, BODY_CHARS);
                if reply.truncated && !text.ends_with('…') {
                    format!("{text}…")
                } else {
                    text
                }
            }
            None => "Finished".to_owned(),
        },
        AttentionReason::Approval { tool } => {
            // The peek names what the call acts on; the row only the tool.
            let call = (preview.and_then(|p| p.reason.as_deref()))
                .or(row.open_request.as_deref())
                .and_then(|line| line.strip_prefix("approve "))
                .unwrap_or(tool);
            clip(&format!("Approve {call}"), BODY_CHARS)
        }
        AttentionReason::Question {} => match row.open_request.as_deref() {
            Some(question) if !question.trim().is_empty() => clip(question, BODY_CHARS),
            _ => "Has a question".to_owned(),
        },
        AttentionReason::Secret {} => "Waiting for private input".to_owned(),
        AttentionReason::UnsupportedRequest { subtype } => {
            with("Needs you in Chasm", Some(&format!("{subtype} request")))
        }
        AttentionReason::RateLimited { resets_at_ms } => {
            Limit::needing(*resets_at_ms).label(crate::sidebar::now_ms())
        }
        AttentionReason::TurnFailed { message } => {
            let label = crate::chat::error_label::error_label(message);
            with("Turn failed", Some(label.as_deref().unwrap_or(message)))
        }
        // Claude can say so while its profile is signed in.
        AttentionReason::SignedOut {} if row.harness == chasm_model::Harness::Claude => {
            crate::harness::signed_out_label(row.harness)
        }
        AttentionReason::SignedOut {} => "Signed out: sign in to continue".to_owned(),
        AttentionReason::SpawnFailed { message } => with("Failed to start", Some(message)),
        AttentionReason::RunLost { .. } => "Stopped unexpectedly".to_owned(),
        AttentionReason::SetupStopped { message: Some(m) } => with("Setup failed", Some(m)),
        AttentionReason::SetupStopped { message: None } => {
            "Setup interrupted: retry it to send its prompts".to_owned()
        }
    }
}

fn project_name(row: &SessionSummary, rows: &HashMap<Key, Row>) -> Option<String> {
    let id = row.project.clone()?;
    match rows.get(&Key::Project { id }) {
        Some(Row::Project(project)) => Some(project.display_name().to_owned()),
        _ => None,
    }
}

/// The worktree's branch, else its directory's name.
fn worktree_label(row: &SessionSummary, rows: &HashMap<Key, Row>) -> Option<String> {
    let worktree = row.worktree.as_ref()?;
    let key = Key::Worktree {
        project: worktree.project.clone(),
        path: worktree.path.clone(),
    };
    let branch = match rows.get(&key) {
        Some(Row::Worktree(w)) => w.branch.clone(),
        _ => None,
    };
    branch.or_else(|| {
        std::path::Path::new(&worktree.path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
    })
}

/// The session's profile's label, unless it is the default or the only
/// one.
fn profile_label(row: &SessionSummary, rows: &HashMap<Key, Row>) -> Option<String> {
    let Some(Row::Daemon(daemon)) = rows.get(&Key::Daemon {}) else {
        return None;
    };
    if daemon.profiles.len() < 2 {
        return None;
    }
    let profile = daemon.profiles.iter().find(|p| p.id == row.profile)?;
    (!profile.default).then(|| profile.label.clone())
}

/// `text` on one line, its whitespace collapsed, cut to `chars` with an
/// ellipsis where it was cut.
fn clip(text: &str, chars: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= chars {
        return line;
    }
    let kept: String = line.chars().take(chars - 1).collect();
    format!("{}…", kept.trim_end())
}

#[cfg(test)]
mod tests {
    use chasm_protocol::{
        DaemonPhase, DaemonRow, EffectiveAttention, Excerpt, Harness, ProfileRow, ProjectId,
        ProjectRow, SessionStatus, WorktreeRef, WorktreeRow,
    };

    use super::*;

    fn session(reason: &AttentionReason) -> SessionSummary {
        SessionSummary {
            parent: None,
            role: Default::default(),
            run_of: None,
            profile: "work".into(),
            harness: Harness::Claude,
            approvals: Default::default(),
            model: None,
            mode: None,
            effort: None,
            defaults: None,
            run_approvals: None,
            id: "01JEB6Q8Z3M4N5P6Q7R8S9T0V1".parse().unwrap(),
            cwd: "/code/chasm__worktrees/redis-auth".into(),
            project: Some(ProjectId("p".into())),
            worktree: Some(WorktreeRef {
                project: ProjectId("p".into()),
                path: "/code/chasm__worktrees/redis-auth".into(),
            }),
            title: Some("Rotating the Cache Signing Key".into()),
            status: SessionStatus::Blocked {},
            clock: None,
            effective_attention: Some(EffectiveAttention {
                rank: reason.rank(),
                reason: reason.clone(),
                cause_id: "c".into(),
                cause_ms: 1,
            }),
            usage_limit: None,
            unseen: false,
            completed: false,
            last_turn_failed: false,
            disposition: None,
            stop: None,
            draft_preview: None,
            queued: 0,
            armed: None,
            unprompted: false,
            background: None,
            subagents: Vec::new(),
            open_request: None,
            open_request_ids: Vec::new(),
            created_ms: 0,
            changed_ms: None,
            last_activity_ms: 0,
        }
    }

    fn profile(id: &str, default: bool) -> ProfileRow {
        ProfileRow {
            id: id.into(),
            label: format!("{}{}", id[..1].to_uppercase(), &id[1..]),
            color: "#000000".into(),
            roots: Vec::new(),
            default,
            harnesses: Vec::new(),
        }
    }

    fn rows(branch: Option<&str>, profiles: Vec<ProfileRow>) -> HashMap<Key, Row> {
        let list = [
            Row::Project(ProjectRow {
                former: Vec::new(),
                worktrees_unread: false,
                muted: false,
                env_hint_hidden: false,
                images_unread: false,
                profile: None,
                id: ProjectId("p".into()),
                name: "infra".into(),
                renamed: None,
                root: "/code/infra".into(),
                common_git_dir: None,
                kind: Default::default(),
                last_harness: None,
                icon: None,
                images: Vec::new(),
                github: None,
            }),
            Row::Worktree(WorktreeRow {
                project: ProjectId("p".into()),
                path: "/code/chasm__worktrees/redis-auth".into(),
                branch: branch.map(Into::into),
                head: None,
                main: false,
                base: None,
                locked: false,
                prunable: false,
                diff: None,
                uncommitted: None,
                commits: 0,
                committed_ms: None,
                created_ms: None,
                pr: None,
                issue: None,
                upstream: None,
            }),
            Row::Daemon(DaemonRow {
                phase: DaemonPhase::Ready {},
                harnesses: Vec::new(),
                usage: Vec::new(),
                plugin_problem: None,
                disk_full: false,
                profiles,
            }),
        ];
        list.into_iter().map(|r| (r.key(), r)).collect()
    }

    fn reply(text: &str, truncated: bool) -> PeekPreview {
        PeekPreview {
            assistant: Some(Excerpt {
                text: text.into(),
                truncated,
                at_ms: 0,
                source: None,
            }),
            ..PeekPreview::default()
        }
    }

    #[test]
    fn a_finished_banner_names_the_session_and_starts_its_reply() {
        let done = AttentionReason::TurnCompleted {};
        let preview = reply("Rotated the token.\nUpdated the secret in SSM.", false);
        let shown = content(
            &session(&done),
            &rows(Some("redis-auth"), Vec::new()),
            &done,
            Some(&preview),
        );
        assert_eq!(
            shown,
            Content {
                title: "Rotating the Cache Signing Key".into(),
                subtitle: "infra · redis-auth".into(),
                body: "Rotated the token. Updated the secret in SSM.".into(),
                thread: "project:p".into(),
            }
        );
        // Without a peek, or a reply in it, the body still says what
        // happened.
        let rows = rows(Some("redis-auth"), Vec::new());
        assert_eq!(
            content(&session(&done), &rows, &done, None).body,
            "Finished"
        );
        let empty = PeekPreview::default();
        assert_eq!(
            content(&session(&done), &rows, &done, Some(&empty)).body,
            "Finished"
        );
    }

    #[test]
    fn a_long_reply_is_cut_to_two_lines_with_an_ellipsis() {
        let done = AttentionReason::TurnCompleted {};
        let rows = rows(None, Vec::new());
        let long = "word ".repeat(100);
        let body = content(&session(&done), &rows, &done, Some(&reply(&long, false))).body;
        assert_eq!(body.chars().count(), BODY_CHARS);
        assert!(body.ends_with("word…"), "{body}");
        // A reply the peek cut short shows it was.
        let body = content(&session(&done), &rows, &done, Some(&reply("Done so", true))).body;
        assert_eq!(body, "Done so…");
        // Multibyte text is cut at characters.
        let wide = "ä".repeat(BODY_CHARS * 2);
        let body = content(&session(&done), &rows, &done, Some(&reply(&wide, false))).body;
        assert_eq!(body.chars().count(), BODY_CHARS);
    }

    #[test]
    fn needs_you_banners_say_what_is_needed() {
        let rows = rows(Some("redis-auth"), Vec::new());
        let approval = AttentionReason::Approval {
            tool: "Bash".into(),
        };
        let mut row = session(&approval);
        row.open_request = Some("approve Bash".into());
        let peek = PeekPreview {
            reason: Some("approve Bash: aws ssm put-parameter --overwrite".into()),
            ..PeekPreview::default()
        };
        assert_eq!(
            content(&row, &rows, &approval, Some(&peek)).body,
            "Approve Bash: aws ssm put-parameter --overwrite"
        );
        assert_eq!(content(&row, &rows, &approval, None).body, "Approve Bash");
        // A failure the peek reports instead isn't taken for the call.
        let failed = PeekPreview {
            reason: Some("exited with status 1".into()),
            ..PeekPreview::default()
        };
        row.open_request = None;
        assert_eq!(
            content(&row, &rows, &approval, Some(&failed)).body,
            "Approve Bash"
        );

        let question = AttentionReason::Question {};
        let mut row = session(&question);
        row.open_request = Some("Which region holds the replica?".into());
        assert_eq!(
            content(&row, &rows, &question, None).body,
            "Which region holds the replica?"
        );
        row.open_request = None;
        assert_eq!(content(&row, &rows, &question, None).body, "Has a question");

        for (reason, body) in [
            (AttentionReason::Secret {}, "Waiting for private input"),
            (
                AttentionReason::TurnFailed {
                    message: "API error:\n  overloaded".into(),
                },
                "Turn failed: API error: overloaded",
            ),
            (
                AttentionReason::TurnFailed {
                    message: r#"API Error: 529 {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#.into(),
                },
                "Turn failed: API overloaded (529)",
            ),
            (
                AttentionReason::SpawnFailed {
                    message: "claude not found".into(),
                },
                "Failed to start: claude not found",
            ),
            (
                AttentionReason::UnsupportedRequest {
                    subtype: "elicitation".into(),
                },
                "Needs you in Chasm: elicitation request",
            ),
            (
                AttentionReason::RateLimited { resets_at_ms: None },
                "Usage limit",
            ),
            (
                AttentionReason::RateLimited {
                    resets_at_ms: Some(1),
                },
                "Usage limit reset · send a message to continue",
            ),
            (
                AttentionReason::SignedOut {},
                "Claude said it was signed out",
            ),
            (
                AttentionReason::SetupStopped {
                    message: Some("`pnpm install` failed".into()),
                },
                "Setup failed: `pnpm install` failed",
            ),
            (
                AttentionReason::RunLost { interrupt: None },
                "Stopped unexpectedly",
            ),
        ] {
            assert_eq!(content(&session(&reason), &rows, &reason, None).body, body);
        }
    }

    #[test]
    fn the_subtitle_places_the_session() {
        let done = AttentionReason::TurnCompleted {};
        // A detached worktree goes by its directory.
        let shown = content(&session(&done), &rows(None, Vec::new()), &done, None);
        assert_eq!(shown.subtitle, "infra · redis-auth");
        // A profile shows only when it isn't the default of several.
        let two = vec![profile("personal", true), profile("work", false)];
        let shown = content(&session(&done), &rows(Some("main"), two), &done, None);
        assert_eq!(shown.subtitle, "infra · main · Work");
        let default = vec![profile("work", true), profile("personal", false)];
        let shown = content(&session(&done), &rows(Some("main"), default), &done, None);
        assert_eq!(shown.subtitle, "infra · main");
        let one = vec![profile("work", false)];
        let shown = content(&session(&done), &rows(Some("main"), one), &done, None);
        assert_eq!(shown.subtitle, "infra · main");
    }

    #[test]
    fn an_untitled_session_takes_its_projects_name() {
        let done = AttentionReason::TurnCompleted {};
        let mut row = session(&done);
        row.title = Some("  ".into());
        let shown = content(&row, &rows(Some("main"), Vec::new()), &done, None);
        assert_eq!(
            (shown.title.as_str(), shown.subtitle.as_str()),
            ("infra", "main")
        );
        row.project = None;
        row.worktree = None;
        let shown = content(&row, &HashMap::new(), &done, None);
        assert_eq!(
            shown,
            Content {
                title: "Chasm".into(),
                subtitle: String::new(),
                body: "Finished".into(),
                thread: format!("session:{}", row.id),
            }
        );
        // A long title is cut.
        row.title = Some("t".repeat(200));
        let title = content(&row, &HashMap::new(), &done, None).title;
        assert_eq!(title.chars().count(), TITLE_CHARS);
    }

    #[test]
    fn notifications_use_custom_project_display_name() {
        let done = AttentionReason::TurnCompleted {};
        let mut map = rows(Some("main"), Vec::new());
        if let Some(Row::Project(p)) = map.get_mut(&Key::Project {
            id: ProjectId("p".into()),
        }) {
            p.renamed = Some("billing".into());
        }
        let shown = content(&session(&done), &map, &done, None);
        assert_eq!(shown.subtitle, "billing · main");

        let mut untitled = session(&done);
        untitled.title = None;
        let shown = content(&untitled, &map, &done, None);
        assert_eq!(shown.title, "billing");
    }
}
