use chasm_protocol::{Job, JobRole, Port, SessionStatus};
use gpui::{Entity, TestAppContext, VisualTestContext};

use super::super::side_chat::tests::{PARENT, shown};
use super::super::tests::id;
use super::*;
use crate::fixtures::{job, jobs_snapshot};

const NAMED: &str = "http://fix.shop.localhost:30512";

/// A shell showing [`PARENT`]'s chat, with `jobs` running.
fn running(jobs: Vec<Job>, cx: &mut TestAppContext) -> (Entity<Shell>, VisualTestContext) {
    let (shell, mut window_cx) = shown(cx, SessionStatus::Idle {}, false, 1);
    let cx = &mut window_cx;
    cx.update(|_, cx| {
        crate::shell::init(cx);
        crate::changes::init(cx);
    });
    shell.update(cx, |shell, cx| {
        let latest = Latest {
            jobs: Some(Rc::new(jobs_snapshot(jobs, None))),
            ..Default::default()
        };
        Latest::set_for_host(shell.host.id(), latest, cx);
    });
    (shell, window_cx)
}

fn serving(owner: JobOwner, worktree: Option<WorktreeRef>) -> Job {
    let mut job = job(owner, JobRole::Command {}, 7, 0);
    job.worktree = worktree;
    job.ports = vec![Port {
        port: 4321,
        web: Some(true),
        named_url: Some(NAMED.into()),
    }];
    job
}

fn port(job: &Job) -> LinePort {
    let port = crate::resources::line_ports(job, &Default::default()).next();
    port.unwrap()
}

fn open(shell: &Entity<Shell>, port: &LinePort, outside: bool, cx: &mut VisualTestContext) {
    shell.update_in(cx, |s, window, cx| {
        s.open_port(port, None, outside, window, cx)
    });
    cx.run_until_parked_with_frame();
}

/// The preview takes no names, so a named page must reach it by its port.
#[gpui::test]
fn a_named_page_opens_beside_its_chat_and_with_shift_outside(cx: &mut TestAppContext) {
    let owner = JobOwner::Agent {
        session: id(PARENT),
    };
    let job = serving(owner, None);
    let (shell, mut cx) = running(vec![job.clone()], cx);
    let cx = &mut cx;
    let port = port(&job);
    open(&shell, &port, true, cx);
    assert_eq!(cx.platform().opened_url().as_deref(), Some(NAMED));
    let page = |cx: &VisualTestContext| {
        shell.read_with(cx, |s, cx| {
            let url = s.open_page(id(PARENT), cx)?.url?;
            Some(url.as_str().to_owned())
        })
    };
    assert_eq!(page(cx), None);
    open(&shell, &port, false, cx);
    assert_eq!(page(cx).as_deref(), Some("http://localhost:4321/"));
}

#[gpui::test]
fn a_page_no_chat_can_show_goes_to_the_systems_browser(cx: &mut TestAppContext) {
    let elsewhere = WorktreeRef {
        project: ProjectId("p".into()),
        path: "/no-agent-here".into(),
    };
    let stray = serving(JobOwner::Stray {}, Some(elsewhere));
    let owned = serving(
        JobOwner::Agent {
            session: id(PARENT),
        },
        None,
    );
    let (shell, mut cx) = running(vec![stray.clone(), owned.clone()], cx);
    let cx = &mut cx;
    // One port of two worktrees: localhost may answer with the other's.
    let mut shared = port(&owned);
    shared.raw_available = false;
    for port in [port(&stray), shared] {
        shell.read_with(cx, |s, cx| {
            assert_eq!(s.port_browser(&port, None, cx), None)
        });
        open(&shell, &port, false, cx);
        assert_eq!(cx.platform().opened_url().as_deref(), Some(NAMED));
    }
}
