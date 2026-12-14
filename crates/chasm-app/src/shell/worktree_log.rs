//! What a worktree without tabs says of its branch, so the user can tell
//! whether it is done with: where it stands against its base, what is
//! uncommitted, its pull request, and the commits only it has. chasmd reads
//! it (`WorktreeLog`) when the worktree shows, and again when its row in
//! the index changes; the last answer stays up meanwhile.

use chasm_protocol::{
    DiffStat, FetchBody, FetchReq, LogCommit, PrState, PullRequest, WorktreeLog, WorktreeRef,
};
use gpui::{ClickEvent, Context, Div, FontWeight, SharedString, div, prelude::*};

use super::Shell;
use crate::fmt::plural;
use crate::sidebar::model::WorktreeGroup;
use crate::style;
use crate::style::Typed as _;

/// Commits of its own the log lists before counting the rest.
pub(super) const LISTED: u32 = 8;

/// The log of the worktree the main area shows without tabs.
pub(super) struct Shown {
    key: Key,
    /// The last answer, kept while a newer one is read; none before the
    /// first.
    log: Option<Result<WorktreeLog, ()>>,
}

impl Shown {
    /// What the pane draws of it.
    pub fn stamp(&self) -> (WorktreeRef, bool) {
        (self.key.worktree.clone(), self.log.is_some())
    }
}

/// What of a worktree's index row changes with its branch: a new key
/// reads the log again.
#[derive(Clone, Debug, PartialEq)]
struct Key {
    worktree: WorktreeRef,
    label: String,
    base: Option<String>,
    commits: u64,
    diff: Option<DiffStat>,
    uncommitted: Option<DiffStat>,
    pr: Option<(u64, PrState, Option<String>)>,
}

impl Key {
    fn of(worktree: &WorktreeRef, group: &WorktreeGroup) -> Self {
        Self {
            worktree: worktree.clone(),
            label: group.label.clone(),
            base: group.base.clone(),
            commits: group.commits,
            diff: group.diff,
            uncommitted: group.uncommitted,
            pr: (group.pr.as_ref()).map(|p| (p.number, p.state, p.head_sha.clone())),
        }
    }
}

/// Where the branch stands against its base.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Verdict {
    /// Everything it committed is in `into`.
    Merged { into: String },
    /// It has commits its base lacks.
    Ahead {
        ahead: u64,
        behind: u64,
        base: String,
    },
    /// It never had commits of its own.
    Level { behind: u64, base: String },
}

impl Verdict {
    fn text(&self) -> String {
        match self {
            Self::Merged { into } => format!("Merged into {into}"),
            Self::Ahead {
                ahead,
                behind: 0,
                base,
            } => format!("{ahead} ahead of {base}"),
            Self::Ahead {
                ahead,
                behind,
                base,
            } => format!("{ahead} ahead, {behind} behind {base}"),
            Self::Level { behind: 0, base } => format!("Nothing beyond {base}"),
            Self::Level { behind, base } => format!("Nothing beyond {base}, {behind} behind"),
        }
    }
}

/// A commit as a line of the log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Line {
    pub subject: String,
    pub sha: String,
    pub age: String,
}

impl Line {
    fn of(c: &LogCommit, now_ms: i64) -> Self {
        Self {
            subject: c.subject.clone(),
            sha: c.oid.chars().take(7).collect(),
            age: age(c.committed_ms, now_ms),
        }
    }
}

/// What the view says of a worktree's branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Summary {
    /// None without a base: the main worktree, or a detached HEAD.
    pub verdict: Option<Verdict>,
    /// The status line's parts after the verdict.
    pub parts: Vec<String>,
    /// Merged, with nothing uncommitted: removing it loses nothing.
    pub done: bool,
    /// Its own commits, newest first, and how many more it has.
    pub commits: Vec<Line>,
    pub more: u64,
    /// With none of its own, the commit it sits on.
    pub sits_on: Option<Line>,
}

/// What `log` says of a branch whose pull request is `pr`, at `now_ms`.
pub(super) fn summary(log: &WorktreeLog, pr: Option<&PullRequest>, now_ms: i64) -> Summary {
    let head = log.head.as_ref();
    // A pull request merged with HEAD as its head, as a squash leaves it.
    let pr_merged = pr.filter(|p| {
        p.state == PrState::Merged
            && p.head_sha.is_some()
            && p.head_sha.as_deref() == head.map(|h| h.oid.as_str())
    });
    let verdict = log.base.as_ref().and_then(|base| {
        let behind = log.behind.unwrap_or(0);
        match log.ahead? {
            0 if log.moved => Some(Verdict::Merged { into: base.clone() }),
            _ if pr_merged.is_some() => Some(Verdict::Merged {
                into: (pr_merged?.base.as_ref()).map_or_else(|| base.clone(), |b| b.branch.clone()),
            }),
            0 => Some(Verdict::Level {
                behind,
                base: base.clone(),
            }),
            ahead => Some(Verdict::Ahead {
                ahead,
                behind,
                base: base.clone(),
            }),
        }
    });
    let dirty = match (log.changed, log.untracked) {
        (Some(c), Some(u)) => Some(c + u),
        _ => None,
    };
    let mut parts = Vec::new();
    match dirty {
        Some(0) => parts.push("No uncommitted changes".to_owned()),
        Some(n) => parts.push(plural(n as usize, "uncommitted file", "uncommitted files")),
        None => {}
    }
    if let Some(head) = head {
        parts.push(format!("last commit {}", ago(head.committed_ms, now_ms)));
    }
    if let Some(pr) = pr {
        let state = match pr.state {
            PrState::Open => "open",
            PrState::Draft => "draft",
            PrState::Merged => "merged",
            PrState::Closed => "closed",
        };
        parts.push(format!("PR #{} {state}", pr.number));
    }
    let done = matches!(verdict, Some(Verdict::Merged { .. })) && dirty == Some(0);
    let commits: Vec<Line> = (log.commits.iter()).map(|c| Line::of(c, now_ms)).collect();
    let more = (log.ahead.unwrap_or(0)).saturating_sub(commits.len() as u64);
    let sits_on = (commits.is_empty())
        .then(|| head.map(|h| Line::of(h, now_ms)))
        .flatten();
    Summary {
        verdict,
        parts,
        done,
        commits,
        more,
        sits_on,
    }
}

/// How long ago `ms` was, briefly: 5m, 3h, 6d, 3w, 4mo, 2y.
fn age(ms: i64, now_ms: i64) -> String {
    let days = (now_ms - ms).max(0) / 86_400_000;
    match days {
        0..14 => crate::sidebar::ago(ms, now_ms),
        14..63 => format!("{}w", days / 7),
        63..730 => format!("{}mo", days / 30),
        _ => format!("{}y", days / 365),
    }
}

/// [`age`] in a sentence: "just now", "3d ago".
fn ago(ms: i64, now_ms: i64) -> String {
    match age(ms, now_ms).as_str() {
        "now" => "just now".to_owned(),
        a => format!("{a} ago"),
    }
}

impl Shell {
    /// Asks chasmd for the log of the worktree that shows without tabs,
    /// when it starts showing and when its row in the index changes.
    pub(super) fn want_worktree_log(&mut self, cx: &mut Context<Self>) {
        let shown = match (&self.worktree, &self.tab, self.loose) {
            (Some(worktree), None, None) if self.history.is_none() => self
                .model
                .worktree(worktree)
                .filter(|(_, group)| !group.folder)
                .map(|(_, group)| Key::of(worktree, group)),
            _ => None,
        };
        let Some(key) = shown else {
            self.worktree_log = None;
            return;
        };
        if self.worktree_log.as_ref().is_some_and(|s| s.key == key) {
            return;
        }
        // The same worktree keeps its answer up while the new one is read.
        let kept = (self.worktree_log.take())
            .filter(|s| s.key.worktree == key.worktree)
            .and_then(|s| s.log);
        let asked = key.clone();
        let this = cx.weak_entity();
        self.hub.update(cx, |hub, _| {
            hub.fetch_then(
                FetchReq::WorktreeLog {
                    worktree: key.worktree.clone(),
                    limit: LISTED,
                },
                this,
                move |this: &mut Self, _, body, cx| {
                    let Some(shown) = (this.worktree_log.as_mut()).filter(|s| s.key == asked)
                    else {
                        return;
                    };
                    shown.log = Some(match body {
                        Ok(FetchBody::WorktreeLog { log }) => Ok(log),
                        _ => Err(()),
                    });
                    cx.notify();
                },
            )
        });
        self.worktree_log = Some(Shown { key, log: kept });
    }

    /// Asks to remove `worktree` as the sidebar's "Remove worktree…" does:
    /// the sheet shows what would be lost before anything goes.
    pub(super) fn ask_remove_worktree(&mut self, worktree: WorktreeRef, cx: &mut Context<Self>) {
        self.pending_sheet = Some(super::PendingSheet::Remove {
            worktree,
            merge: false,
        });
        cx.notify();
    }

    /// The summary of the log shown for `worktree`, once read.
    fn worktree_summary(&self, worktree: &WorktreeRef) -> Option<Result<Summary, ()>> {
        let shown = (self.worktree_log.as_ref()).filter(|s| s.key.worktree == *worktree)?;
        let pr = self.model.worktree_pr(worktree);
        Some(match shown.log.as_ref()? {
            Ok(log) => Ok(summary(log, pr, crate::sidebar::now_ms())),
            Err(()) => Err(()),
        })
    }

    /// Whether removing `worktree` is what its view offers first: its
    /// branch is merged and nothing is uncommitted.
    pub(super) fn worktree_done(&self, worktree: &WorktreeRef) -> bool {
        matches!(self.worktree_summary(worktree), Some(Ok(s)) if s.done)
    }

    /// The status line under the worktree's name: a quiet placeholder
    /// until chasmd answers.
    pub(super) fn worktree_status(&self, worktree: &WorktreeRef) -> Option<Div> {
        let row = div()
            .id("worktree-status")
            .debug_selector(|| "worktree-status".to_owned())
            .flex()
            .flex_wrap()
            .justify_center()
            .items_center()
            .gap(style::r(6.));
        let line = |row| Some(div().max_w(style::r(620.)).px(style::r(24.)).child(row));
        let summary = match self.worktree_summary(worktree) {
            None if self.worktree_log.is_some() => {
                return line(row.child(caption("Reading the branch…", style::faint())));
            }
            None => return None,
            Some(Err(())) => {
                return line(row.child(caption("Couldn't read the branch", style::faint())));
            }
            Some(Ok(s)) => s,
        };
        let verdict = summary.verdict.as_ref().map(|v| {
            let tone = match v {
                Verdict::Merged { .. } => style::merged(),
                Verdict::Ahead { .. } => style::text2(),
                Verdict::Level { .. } => style::muted(),
            };
            caption(v.text(), tone)
        });
        let mut items: Vec<Div> = verdict.into_iter().collect();
        items.extend(
            summary
                .parts
                .into_iter()
                .map(|p| caption(p, style::faint())),
        );
        let mut row = row;
        for (n, item) in items.into_iter().enumerate() {
            if n > 0 {
                row = row.child(caption("·", style::faint()));
            }
            row = row.child(item);
        }
        line(row)
    }

    /// The branch's own commits, newest first, or the commit it sits on
    /// when it has none; nothing until read, nor without a base.
    pub(super) fn worktree_commits(&self, worktree: &WorktreeRef) -> Option<gpui::Stateful<Div>> {
        let summary = self.worktree_summary(worktree)?.ok()?;
        let verdict = summary.verdict.as_ref()?;
        let mut section = div()
            .id("worktree-log")
            .debug_selector(|| "worktree-log".to_owned())
            .w_full()
            .max_w(style::r(620.))
            .px(style::r(24.))
            .pt(style::r(20.))
            .flex()
            .flex_col()
            .child(heading("ON THIS BRANCH"));
        if summary.commits.is_empty() {
            let lead = match verdict {
                Verdict::Merged { into } => format!("Its commits are in {into}. It sits on"),
                _ => "No commits of its own. It sits on".to_owned(),
            };
            let sits = div()
                .px(style::r(10.))
                .py(style::r(4.))
                .flex()
                .flex_wrap()
                .gap(style::r(6.))
                .ty(style::ty::CAPTION)
                .text_color(style::faint())
                .child(lead);
            let sits = match &summary.sits_on {
                Some(line) => sits
                    .child(
                        div()
                            .ty(style::ty::CAPTION.mono())
                            .text_color(style::muted())
                            .child(SharedString::from(line.sha.clone())),
                    )
                    .child(
                        div()
                            .text_color(style::muted())
                            .child(SharedString::from(line.subject.clone())),
                    )
                    .child(SharedString::from(format!("· {}", line.age))),
                None => sits.child("no commit."),
            };
            return Some(section.child(sits));
        }
        for line in summary.commits {
            section = section.child(commit_row(line));
        }
        if summary.more > 0 {
            section = section.child(
                div()
                    .px(style::r(10.))
                    .pt(style::r(2.))
                    .ty(style::ty::CAPTION)
                    .text_color(style::faint())
                    .child(SharedString::from(format!("+{} more", summary.more))),
            );
        }
        Some(section)
    }

    /// The view's Remove button: filled when removing loses nothing.
    pub(super) fn remove_button(
        &self,
        worktree: &WorktreeRef,
        can_act: bool,
        cx: &Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        if self
            .model
            .worktree(worktree)
            .is_none_or(|(_, w)| w.main || w.folder)
        {
            return None;
        }
        // As the view's other buttons, filled with the accent when primary.
        let button = div()
            .id("empty-remove-worktree")
            .debug_selector(|| "empty-remove-worktree".to_owned())
            .flex_none()
            .px(style::r(10.))
            .py(style::r(3.))
            .rounded(style::radius::R6)
            .border_1()
            .ty(style::ty::LABEL)
            .cursor_pointer()
            .child("Remove worktree…");
        let button = match self.worktree_done(worktree) {
            true => button
                .bg(style::accent())
                .border_color(style::accent())
                .text_color(style::on_accent())
                .font_weight(FontWeight::MEDIUM)
                .hover(|s| s.opacity(0.88)),
            false => button
                .border_color(style::edge())
                .text_color(style::text())
                .hover(|s| s.bg(style::hover())),
        };
        let worktree = worktree.clone();
        Some(button.when(can_act, |b| {
            b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.ask_remove_worktree(worktree.clone(), cx)
            }))
        }))
    }
}

fn caption(text: impl Into<SharedString>, color: gpui::Rgba) -> Div {
    div()
        .ty(style::ty::CAPTION)
        .text_color(color)
        .whitespace_nowrap()
        .child(text.into())
}

/// A section's heading in the view, as "Continue in" has.
pub(super) fn heading(text: impl Into<SharedString>) -> Div {
    div()
        .px(style::r(10.))
        .pb(style::r(4.))
        .ty(style::ty::CAPTION)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(style::faint())
        .child(text.into())
}

fn commit_row(line: Line) -> Div {
    let faint = |text: String| {
        div()
            .flex_none()
            .whitespace_nowrap()
            .ty(style::ty::CAPTION)
            .text_color(style::faint())
            .child(SharedString::from(text))
    };
    div()
        .h(style::r(26.))
        .px(style::r(10.))
        .flex()
        .items_center()
        .gap(style::r(12.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .ty(style::ty::UI)
                .text_color(style::text2())
                .child(SharedString::from(line.subject)),
        )
        .child(faint(line.sha).ty(style::ty::CAPTION.mono()))
        .child(faint(line.age).w(style::r(32.)).flex().justify_end())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chasm_protocol::PrBase;

    const NOW: i64 = 1_796_563_845_000;
    const DAY: i64 = 86_400_000;

    fn commit(n: u8, days_ago: i64) -> LogCommit {
        LogCommit {
            oid: format!("{n:02}{}", "ab".repeat(19)),
            subject: format!("change {n}"),
            committed_ms: NOW - days_ago * DAY,
        }
    }

    fn log(ahead: u64, behind: u64, moved: bool, dirty: (u32, u32)) -> WorktreeLog {
        let commits: Vec<LogCommit> = (0..ahead.min(LISTED as u64) as u8)
            .map(|n| commit(n, n as i64 + 1))
            .collect();
        WorktreeLog {
            base: Some("main".into()),
            ahead: Some(ahead),
            behind: Some(behind),
            moved,
            changed: Some(dirty.0),
            untracked: Some(dirty.1),
            head: Some(commits.first().cloned().unwrap_or_else(|| commit(9, 30))),
            commits,
        }
    }

    fn pr(state: PrState, head: Option<&str>) -> PullRequest {
        PullRequest {
            number: 42,
            url: "https://github.com/o/r/pull/42".into(),
            state,
            checks: None,
            review: None,
            head_sha: head.map(str::to_owned),
            base: Some(PrBase {
                owner: "o".into(),
                name: "r".into(),
                branch: "main".into(),
            }),
        }
    }

    #[test]
    fn a_merged_clean_branch_is_done_and_shows_what_it_sits_on() {
        let s = summary(&log(0, 118, true, (0, 0)), None, NOW);
        assert_eq!(
            s.verdict,
            Some(Verdict::Merged {
                into: "main".into()
            })
        );
        assert_eq!(s.verdict.as_ref().unwrap().text(), "Merged into main");
        assert_eq!(s.parts, ["No uncommitted changes", "last commit 4w ago"]);
        assert!(s.done);
        assert!(s.commits.is_empty());
        let on = s.sits_on.unwrap();
        assert_eq!(
            (on.sha.as_str(), on.subject.as_str()),
            ("09ababa", "change 9")
        );
    }

    #[test]
    fn a_branch_ahead_lists_its_commits_and_counts_the_rest() {
        let s = summary(&log(11, 3, true, (0, 0)), None, NOW);
        assert_eq!(
            s.verdict.as_ref().unwrap().text(),
            "11 ahead, 3 behind main"
        );
        assert!(!s.done);
        assert_eq!(s.commits.len(), LISTED as usize);
        assert_eq!(s.commits[0].subject, "change 0");
        assert_eq!(s.commits[0].age, "1d");
        assert_eq!(s.more, 3);
        assert_eq!(s.sits_on, None);
        let level = summary(&log(2, 0, true, (0, 0)), None, NOW);
        assert_eq!(level.verdict.unwrap().text(), "2 ahead of main");
    }

    #[test]
    fn uncommitted_files_keep_a_merged_branch_from_being_done() {
        let s = summary(&log(0, 0, true, (2, 1)), None, NOW);
        assert!(matches!(s.verdict, Some(Verdict::Merged { .. })));
        assert_eq!(s.parts[0], "3 uncommitted files");
        assert!(!s.done);
    }

    #[test]
    fn a_branch_that_never_moved_is_not_called_merged() {
        let s = summary(&log(0, 5, false, (0, 0)), None, NOW);
        assert_eq!(
            s.verdict,
            Some(Verdict::Level {
                behind: 5,
                base: "main".into()
            })
        );
        assert_eq!(s.verdict.unwrap().text(), "Nothing beyond main, 5 behind");
        assert!(!s.done);
        assert!(s.sits_on.is_some());
    }

    #[test]
    fn a_pull_request_merged_at_head_counts_as_merged() {
        let l = log(2, 4, true, (0, 0));
        let head = l.head.as_ref().unwrap().oid.clone();
        let s = summary(&l, Some(&pr(PrState::Merged, Some(&head))), NOW);
        assert!(matches!(s.verdict, Some(Verdict::Merged { .. })));
        assert!(s.done);
        assert_eq!(s.parts.last().unwrap(), "PR #42 merged");
        // Commits after the merge are the branch's own again.
        let s = summary(&l, Some(&pr(PrState::Merged, Some("ffff"))), NOW);
        assert!(matches!(s.verdict, Some(Verdict::Ahead { .. })));
        let s = summary(&l, Some(&pr(PrState::Open, Some(&head))), NOW);
        assert_eq!(s.parts.last().unwrap(), "PR #42 open");
        assert!(!s.done);
    }

    #[test]
    fn without_a_base_only_the_files_and_last_commit_show() {
        let mut l = log(0, 0, true, (0, 0));
        l.base = None;
        l.ahead = None;
        l.behind = None;
        let s = summary(&l, None, NOW);
        assert_eq!(s.verdict, None);
        assert!(!s.done);
        assert_eq!(s.parts.len(), 2);
    }

    #[test]
    fn ages_grow_coarser_with_time() {
        assert_eq!(age(NOW - 3 * DAY, NOW), "3d");
        assert_eq!(age(NOW - 20 * DAY, NOW), "2w");
        assert_eq!(age(NOW - 120 * DAY, NOW), "4mo");
        assert_eq!(age(NOW - 800 * DAY, NOW), "2y");
        assert_eq!(ago(NOW, NOW), "just now");
    }
}
