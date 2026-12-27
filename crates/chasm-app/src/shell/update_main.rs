//! Bringing a project's main checkout up to date with the remote branch it
//! tracks: chasmd fetches it and moves the branch and its files forward,
//! and a toast says so, or the banner why it didn't. While an agent works
//! there the banner asks first, as its files would change under it.

use super::*;
use crate::fmt::plural;
use chasm_protocol::{BusyAgent, BusyReason, GitAct, GitDone};

/// An update chasmd is running.
pub(super) struct Updating {
    pub(super) worktree: WorktreeRef,
    pub(super) label: String,
}

/// An update chasmd refused for an agent at work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BusyUpdate {
    pub(super) worktree: WorktreeRef,
    pub(super) label: String,
    /// What the agent does, a clause.
    busy: String,
}

impl BusyUpdate {
    /// It, as the banner says it.
    pub(super) fn waiting(self) -> String {
        format!(
            "Updating {} changes files in its checkout, where {}.",
            self.label, self.busy
        )
    }
}

impl Shell {
    /// The main checkout of the selected worktree's project.
    fn main_checkout(&self) -> Option<(WorktreeRef, &crate::sidebar::model::WorktreeGroup)> {
        let selected = self.selected_worktree()?;
        let (project, _) = self.model.worktree(&selected)?;
        let main = project.worktrees.iter().find(|w| w.main && !w.folder)?;
        let worktree = WorktreeRef {
            project: project.id.clone(),
            path: main.path.clone(),
        };
        Some((worktree, main))
    }

    /// The remote branch `update-main` updates from.
    pub(super) fn update_source(&self) -> Option<String> {
        let (_, main) = self.main_checkout()?;
        Some(main.upstream.as_ref()?.name.clone())
    }

    /// Why the project's main checkout can't be updated now; `None` if it
    /// can.
    pub(super) fn update_blocked(&self) -> Option<&'static str> {
        let Some((worktree, main)) = self.main_checkout() else {
            return Some("Not in a git project.");
        };
        if main.detached {
            return Some("The main checkout is on no branch.");
        }
        if main.upstream.is_none() {
            return Some("The main checkout's branch tracks no remote branch.");
        }
        (self.updating.values().any(|u| u.worktree == worktree)).then_some("It is being updated.")
    }

    /// Asks chasmd to update the main checkout of the selected project.
    pub(super) fn update_main(&mut self, cx: &mut Context<Self>) {
        if let Some((worktree, _)) = self.main_checkout() {
            self.update_main_in(worktree, false, cx);
        }
    }

    /// Asks chasmd to update `worktree`, a main checkout; with `busy` even
    /// while an agent works there.
    pub(super) fn update_main_in(
        &mut self,
        worktree: WorktreeRef,
        busy: bool,
        cx: &mut Context<Self>,
    ) {
        if self.updating.values().any(|u| u.worktree == worktree) {
            return;
        }
        let Some((_, group)) = self.model.worktree(&worktree).filter(|(_, g)| !g.detached) else {
            return;
        };
        let label = group.label.clone();
        self.notice = None;
        let action = Action::Git {
            worktree: worktree.clone(),
            act: GitAct::Update {
                branch: label.clone(),
                busy,
            },
        };
        let id = self.hub.update(cx, |hub, _| hub.act(action));
        self.updating.insert(id, Updating { worktree, label });
        let this = cx.weak_entity();
        self.hub
            .update(cx, |hub, _| hub.on_acked(id, this, Self::main_updated));
        cx.notify();
    }

    /// chasmd answered the update `id`.
    fn main_updated(&mut self, id: ActionId, result: ActResult, cx: &mut Context<Self>) {
        let Some(Updating { worktree, label }) = self.updating.remove(&id) else {
            return;
        };
        match &result {
            ActResult::Done {
                created:
                    Some(Created::Git(GitDone::Updated {
                        branch,
                        from,
                        commits,
                    })),
                ..
            } => {
                let said = match *commits {
                    0 => format!("{branch} has every commit of {from}."),
                    n => format!(
                        "Updated {branch}, {} from {from}.",
                        plural(n as usize, "commit", "commits")
                    ),
                };
                self.toast(said, None, cx);
            }
            ActResult::Done { .. } => {}
            ActResult::Rejected {
                reason:
                    Rejection::Busy {
                        reason,
                        agent: Some(BusyAgent { session, .. }),
                    },
            } => {
                let who = match self.model.agent(*session) {
                    Some(agent) => format!("“{}”", agent.title),
                    None => "an agent".to_owned(),
                };
                let does = match reason {
                    BusyReason::Request {} => "is waiting for your answer",
                    _ => "is running a turn",
                };
                self.notice = Some(Notice::UpdateBusy(BusyUpdate {
                    worktree,
                    label,
                    busy: format!("{who} {does}"),
                }));
            }
            ActResult::Rejected { reason } => {
                let host = self.host.id();
                let on = match HostRegistry::try_global(cx).filter(|_| !host.is_local()) {
                    Some(hosts) => format!(" on {}", hosts.read(cx).host_display_name(host)),
                    None => String::new(),
                };
                let why = describe(reason);
                let why = why.trim_end_matches('.');
                self.notice = Some(Notice::Failed(format!(
                    "Couldn't update {label}{on}: {why}."
                )));
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prefix::Cmd;
    use crate::shell::sidebar_view::tests::{index_events, mount, rows};
    use chasm_protocol::{GitRefused, UpdateRefused, UpstreamRow};
    use gpui::{TestAppContext, VisualTestContext};

    const COUNT: &str = "behind-/w/0";

    fn main() -> WorktreeRef {
        WorktreeRef {
            project: chasm_protocol::ProjectId("p".into()),
            path: "/w/0".into(),
        }
    }

    fn behind(n: u64) -> Option<UpstreamRow> {
        Some(UpstreamRow {
            name: "origin/main".into(),
            behind: Some(n),
            ahead: 0,
            failed: false,
            checked_ms: None,
        })
    }

    fn with_upstream(upstream: Option<UpstreamRow>) -> Vec<Row> {
        let mut rows = rows(2, 0);
        for row in &mut rows {
            if let Row::Worktree(w) = row
                && w.main
            {
                w.branch = Some("main".into());
                w.upstream = upstream.clone();
            }
        }
        rows
    }

    /// A window beside a main checkout that stands so to its remote branch.
    fn shown(
        cx: &mut TestAppContext,
        upstream: Option<UpstreamRow>,
    ) -> (Entity<Shell>, Entity<SyncHub>, &mut VisualTestContext) {
        let (shell, cx) = mount(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let workspace = crate::shell::tests::workspace_events(cx, 0, vec![]);
        hub.update(cx, |hub, cx| {
            let handle = hub.handle(&Topic::Index {}).unwrap();
            let rows = with_upstream(upstream);
            hub.apply_events(index_events(handle, true, 0, rows), cx);
            hub.apply_events(workspace, cx);
        });
        cx.run_until_parked();
        shell.update(cx, |s, cx| {
            s.worktree = Some(main());
            cx.notify();
        });
        cx.run_until_parked();
        (shell, hub, cx)
    }

    fn tell(hub: &Entity<SyncHub>, upstream: Option<UpstreamRow>, cx: &mut VisualTestContext) {
        hub.update(cx, |hub, cx| {
            let handle = hub.handle(&Topic::Index {}).unwrap();
            let rows = (with_upstream(upstream).into_iter())
                .filter(|r| matches!(r, Row::Worktree(w) if w.main))
                .collect();
            hub.apply_events(index_events(handle, false, 1, rows), cx);
        });
        cx.run_until_parked();
    }

    /// The updates sent, each with whether an agent at work is no reason
    /// not to.
    fn updates(hub: &Entity<SyncHub>, cx: &mut VisualTestContext) -> Vec<(ActionId, bool)> {
        hub.read_with(cx, |h, _| {
            (h.acted().iter())
                .filter_map(|(id, a)| match a {
                    Action::Git {
                        worktree,
                        act: GitAct::Update { branch, busy },
                    } => {
                        assert_eq!((worktree, branch.as_str()), (&main(), "main"));
                        Some((*id, *busy))
                    }
                    _ => None,
                })
                .collect()
        })
    }

    fn ack(hub: &Entity<SyncHub>, id: ActionId, result: ActResult, cx: &mut VisualTestContext) {
        hub.update(cx, |hub, cx| {
            let ack = chasm_client::Event::Ack {
                action_id: id,
                result,
            };
            hub.apply_events(vec![ack], cx);
        });
        cx.run_until_parked();
    }

    fn click(selector: &'static str, cx: &mut VisualTestContext) {
        let at = cx.debug_bounds(selector).expect(selector).center();
        cx.simulate_click(at, gpui::Modifiers::default());
        cx.run_until_parked();
    }

    fn updated(commits: u64) -> ActResult {
        ActResult::Done {
            created: Some(Created::Git(GitDone::Updated {
                branch: "main".into(),
                from: "origin/main".into(),
                commits,
            })),
            draft_rev: None,
        }
    }

    fn banner(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Option<String> {
        shell.read_with(cx, |s, _| s.notice.clone().map(Notice::into_text))
    }

    #[gpui::test]
    fn the_count_shows_only_while_there_is_one_and_moves_no_line(cx: &mut TestAppContext) {
        let (_, hub, cx) = shown(cx, behind(3));
        let line = |cx: &mut VisualTestContext| cx.debug_bounds("worktree-/w/0").unwrap();
        assert!(cx.debug_bounds(COUNT).is_some());
        let at = line(cx);
        let failed = UpstreamRow {
            behind: None,
            failed: true,
            ..behind(0).unwrap()
        };
        for none in [behind(0), Some(failed), None] {
            tell(&hub, none, cx);
            assert!(cx.debug_bounds(COUNT).is_none());
            assert_eq!(line(cx), at);
        }
    }

    #[gpui::test]
    fn a_click_updates_once_and_says_what_came(cx: &mut TestAppContext) {
        let (shell, hub, cx) = shown(cx, behind(3));
        click(COUNT, cx);
        let sent = updates(&hub, cx);
        assert!(matches!(sent[..], [(_, false)]));
        // The line says it is updating instead, and nothing asks twice.
        assert!(cx.debug_bounds(COUNT).is_none());
        shell.update(cx, |s, cx| {
            assert_eq!(s.update_blocked(), Some("It is being updated."));
            s.update_main(cx);
        });
        assert_eq!(updates(&hub, cx).len(), 1);
        ack(&hub, sent[0].0, updated(3), cx);
        shell.read_with(cx, |s, _| {
            let said: Vec<_> = s.toasts.toasts.iter().map(|t| t.text.clone()).collect();
            assert_eq!(said, ["Updated main, 3 commits from origin/main."]);
            assert!(s.notice.is_none());
            assert_eq!(s.update_blocked(), None);
        });
    }

    #[gpui::test]
    fn the_command_updates_the_main_checkout_from_any_worktree(cx: &mut TestAppContext) {
        let (shell, hub, cx) = shown(cx, behind(0));
        let linked = WorktreeRef {
            path: "/w/1".into(),
            ..main()
        };
        shell.update(cx, |s, _| s.worktree = Some(linked.clone()));
        shell.read_with(cx, |s, _| {
            assert_eq!(s.update_source().as_deref(), Some("origin/main"));
        });
        cx.update(|window, cx| shell.update(cx, |s, cx| s.run(Cmd::UpdateMain, window, cx)));
        assert_eq!(updates(&hub, cx).len(), 1);
        let id = updates(&hub, cx)[0].0;
        ack(&hub, id, updated(0), cx);
        shell.read_with(cx, |s, _| {
            let said: Vec<_> = s.toasts.toasts.iter().map(|t| t.text.clone()).collect();
            assert_eq!(said, ["main has every commit of origin/main."]);
        });
        tell(&hub, None, cx);
        shell.update(cx, |s, _| s.worktree = Some(linked));
        shell.read_with(cx, |s, _| {
            let why = "The main checkout's branch tracks no remote branch.";
            assert_eq!(s.update_blocked(), Some(why));
        });
    }

    #[gpui::test]
    fn a_refusal_says_why_in_the_banner(cx: &mut TestAppContext) {
        let (shell, hub, cx) = shown(cx, behind(3));
        click(COUNT, cx);
        let id = updates(&hub, cx)[0].0;
        let refused = UpdateRefused::Uncommitted {
            from: "origin/main".into(),
            files: vec!["Cargo.toml".into()],
        };
        let reason = Rejection::Git(GitRefused::Update(refused));
        ack(&hub, id, ActResult::Rejected { reason }, cx);
        let said = banner(&shell, cx).unwrap();
        assert!(said.starts_with("Couldn't update main: "), "{said}");
        assert!(said.ends_with("changes here: Cargo.toml."), "{said}");
        assert!(cx.debug_bounds(COUNT).is_some());
    }

    #[gpui::test]
    fn an_agent_at_work_is_asked_about_before_its_files_change(cx: &mut TestAppContext) {
        let (shell, hub, cx) = shown(cx, behind(3));
        click(COUNT, cx);
        let id = updates(&hub, cx)[0].0;
        let agent = shell.read_with(cx, |s, _| s.model.agents().next().unwrap().id);
        let reason = Rejection::Busy {
            reason: BusyReason::Turn {},
            agent: Some(BusyAgent {
                session: agent,
                checkout: "/w/0".into(),
                rebase_onto: None,
            }),
        };
        ack(&hub, id, ActResult::Rejected { reason }, cx);
        let said = banner(&shell, cx).unwrap();
        assert!(
            said.starts_with("Updating main changes files in its checkout, where “"),
            "{said}"
        );
        assert!(said.ends_with("is running a turn."), "{said}");
        assert_eq!(updates(&hub, cx).len(), 1, "nothing goes ahead unasked");
        click("update-anyway", cx);
        assert!(matches!(updates(&hub, cx)[..], [_, (_, true)]));
        assert_eq!(banner(&shell, cx), None);
    }

    /// The click goes to the machine that has the project, which then
    /// shows, as it may have something to ask.
    #[gpui::test]
    fn a_server_s_count_updates_there_and_names_it(cx: &mut TestAppContext) {
        use crate::hosts::HostId;
        use crate::shell::machines_tests::{chats, mount, server};
        let (m, cx) = mount(&["build-box"], cx);
        let box_ = server("build-box");
        let mut rows = chats(&[1]);
        for row in &mut rows {
            if let Row::Worktree(w) = row {
                w.upstream = behind(3);
            }
        }
        m.connect(&HostId::Local, chats(&[2]), 2, cx);
        m.connect(&box_, rows, 1, cx);
        assert!(m.root.read_with(cx, |r, _| r.active_host.is_local()));
        let there = WorktreeRef {
            path: "/p".into(),
            ..main()
        };
        m.root.update_in(cx, |r, window, cx| {
            let event = SidebarEvent::UpdateMain(there.clone());
            r.handle_hosted_sidebar_event(box_.clone(), event, window, cx);
        });
        cx.run_until_parked();
        assert!(m.root.read_with(cx, |r, _| r.active_host == box_));
        let mut sent = |host: &HostId| {
            m.hub(host, cx).read_with(cx, |h, _| {
                (h.acted().iter())
                    .filter(|(_, a)| {
                        matches!(a, Action::Git { worktree, act: GitAct::Update { .. } }
                            if *worktree == there)
                    })
                    .map(|(id, _)| *id)
                    .collect::<Vec<_>>()
            })
        };
        assert!(sent(&HostId::Local).is_empty());
        let id = sent(&box_)[0];
        let refused = UpdateRefused::Unreachable {
            from: "origin/main".into(),
            message: "no route".into(),
        };
        let reason = Rejection::Git(GitRefused::Update(refused));
        ack(&m.hub(&box_, cx), id, ActResult::Rejected { reason }, cx);
        let said = banner(&m.shell(&box_, cx), cx).unwrap();
        assert!(
            said.starts_with("Couldn't update main on build-box: "),
            "{said}"
        );
    }
}
