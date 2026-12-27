//! The notifier against a hub fed by hand, on a system that takes every
//! banner without showing it. The sound configured is a file that isn't
//! there, so none plays.

use std::time::Duration;

use chasm_client::{ConnState, Event};
use chasm_core::channel::{Channel, ChannelPaths};
use chasm_protocol::{
    AppConfig, AttentionReason, DaemonPhase, EffectiveAttention, ServerMsg, SessionStatus, SubId,
    TopicSnapshot,
};
use gpui::TestAppContext;

use super::*;
use crate::sidebar::model::tests::{id, project, session, terminal};
use crate::sync::SyncHub;

struct Fixture {
    notifier: Entity<Notifier>,
    hub: Entity<SyncHub>,
    config: AppConfig,
    /// Counts the subscriptions, each publish being a new one.
    sub: u32,
    _dir: tempfile::TempDir,
}

/// A project's agent `n`, drawing attention for `reason`.
fn alerting(n: u8, project: Option<&str>, reason: AttentionReason) -> Row {
    let Row::Session(mut s) = session(n, "/a", project, SessionStatus::Idle {}) else {
        unreachable!()
    };
    s.effective_attention = Some(EffectiveAttention {
        rank: reason.rank(),
        reason,
        cause_id: cause(n),
        cause_ms: 1,
    });
    Row::Session(s)
}

fn local(this: &mut Notifier) -> &mut Followed {
    this.hosts.get_mut(&HostId::Local).unwrap()
}

fn cause(n: u8) -> String {
    format!("cause-{n}")
}

fn a(muted: bool) -> Row {
    let Row::Project(mut p) = project("a", "alpha", "/a") else {
        unreachable!()
    };
    p.muted = muted;
    Row::Project(p)
}

impl Fixture {
    fn new(cx: &mut TestAppContext) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let paths = ChannelPaths::new(Channel::parse("test").unwrap(), dir.path(), 0);
        cx.update(|cx| {
            chasm_ui::theme::init(cx);
            SyncHub::init_offline(cx);
            let status = Status::Authorized {
                alerts: true,
                badges: true,
            };
            notify::init_for_tests(cx, status);
            Notifier::init(&paths, cx);
            Notifier::global(cx).update(cx, |this, cx| this.set_enabled(true, cx));
        });
        cx.run_until_parked();
        let snapshot: serde_json::Value = serde_json::from_str(include_str!(
            "../../../chasm-protocol/fixtures/server/snapshot-workspace-config.json"
        ))
        .unwrap();
        let config = &snapshot["Snapshot"]["body"]["Workspace"]["config"];
        let mut config: AppConfig = serde_json::from_value(config.clone()).unwrap();
        let missing = || Some("chasm-no-such-file.wav".parse().unwrap());
        config.notification_sounds = NotificationSounds {
            needs_you: missing(),
            finished: missing(),
            shell: missing(),
        };
        let fixture = Self {
            notifier: cx.update(|cx| Notifier::global(cx)),
            hub: cx.update(|cx| SyncHub::global(cx)),
            config,
            sub: 0,
            _dir: dir,
        };
        let connecting = [
            Event::State(ConnState::Connecting),
            Event::State(ConnState::Negotiating),
            Event::Welcome {
                instance: "01JEB6Q8Z3M4N5P6Q7R8S9T0VW".parse().unwrap(),
                build_id: "b".into(),
                build_seq: 1,
                projection_epoch: 1,
                store_id: "0".repeat(32),
                phase: DaemonPhase::Ready {},
            },
            Event::State(ConnState::Synchronizing),
        ];
        let hub = fixture.hub.clone();
        cx.update(|cx| hub.update(cx, |hub, cx| hub.apply_events(connecting.into(), cx)));
        fixture
    }

    fn publish(&mut self, topic: Topic, body: TopicSnapshot, cx: &mut TestAppContext) {
        self.sub += 1;
        let sub = SubId(self.sub);
        cx.update(|cx| {
            self.hub.update(cx, |hub, cx| {
                let handle = hub.handle(&topic).unwrap();
                let msg = ServerMsg::Snapshot { sub, seq: 0, body };
                let events = vec![
                    Event::Resubscribed { handle, sub },
                    Event::Topic { handle, msg },
                    Event::State(ConnState::Ready),
                ];
                hub.apply_events(events, cx);
            })
        });
        cx.run_until_parked();
    }

    fn rows(&mut self, rows: Vec<Row>, cx: &mut TestAppContext) {
        self.publish(Topic::Index {}, TopicSnapshot::Index { rows }, cx);
    }

    fn scope(&mut self, banners: BannerScope, cx: &mut TestAppContext) {
        self.config.banners = banners;
        let body = TopicSnapshot::Workspace {
            sidebar_projects: Vec::new(),
            profile: None,
            ui_state: None,
            display: None,
            config: Some(Box::new(self.config.clone())),
            rows: Vec::new(),
        };
        self.publish(Topic::Workspace {}, body, cx);
    }

    /// Has the banner of agent `n`'s cause posted, as once its peek came,
    /// and returns whether it was.
    fn post(&self, n: u8, reason: AttentionReason, cx: &mut TestAppContext) -> bool {
        let banner = Banner {
            session: id(n),
            cause_id: cause(n),
            rank: reason.rank(),
            reason,
            visible: false,
        };
        cx.update(|cx| {
            self.notifier.update(cx, |this, cx| {
                let of = this.hosts[&HostId::Local].handle.clone();
                this.post_banner(&of, &banner, None, cx);
                local(this).posted.has(Selection::Agent(id(n)))
            })
        })
    }

    /// Raises agent `n`'s cause and waits its burst out. Returns whether a
    /// sound played.
    fn raise(&self, n: u8, cx: &mut TestAppContext) -> bool {
        cx.update(|cx| {
            self.notifier.update(cx, |this, cx| {
                this.sound_gate = SoundGate::default();
                let edge = AttentionEdge::Raised {
                    session: id(n),
                    cause_id: cause(n),
                };
                this.edges(&HostId::Local, &AttentionEdges(vec![edge]), cx);
            })
        });
        cx.executor()
            .advance_clock(policy::COALESCE + Duration::from_millis(20));
        cx.run_until_parked();
        cx.update(|cx| {
            self.notifier.update(cx, |this, cx| {
                this.post_due(&HostId::Local, cx);
                !this.sound_gate.allow(cx.background_executor().now())
            })
        })
    }

    /// Has a program in `terminal` notify. Returns whether it raised a
    /// banner, and whether it played a sound.
    fn notice(&self, terminal: TerminalId, cx: &mut TestAppContext) -> (bool, bool) {
        cx.update(|cx| {
            self.notifier.update(cx, |this, cx| {
                this.sound_gate = SoundGate::default();
                local(this).posted = policy::Posted::default();
                this.post_notice(&HostId::Local, terminal, "Build", "done", cx);
                (
                    local(this).posted.has(Selection::Terminal(terminal)),
                    !this.sound_gate.allow(cx.background_executor().now()),
                )
            })
        })
    }
}

#[gpui::test]
fn muting_a_project_silences_it_and_takes_its_banner_back(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx);
    f.scope(BannerScope::Everything, cx);
    let ask = || AttentionReason::Question {};
    let rows = |muted| {
        vec![
            a(muted),
            alerting(1, Some("a"), ask()),
            alerting(2, None, ask()),
        ]
    };
    f.rows(rows(false), cx);
    assert!(f.post(1, ask(), cx) && f.post(2, ask(), cx));
    f.rows(rows(true), cx);
    let posted = |f: &Fixture, n, cx: &mut TestAppContext| {
        f.notifier.update(cx, |this, _| {
            local(this).posted.has(Selection::Agent(id(n)))
        })
    };
    assert!(!posted(&f, 1, cx), "its banner is taken back");
    assert!(posted(&f, 2, cx), "one without a project stays");
    // Muted while its peek was fetched, and muted all along.
    assert!(!f.post(1, ask(), cx));
    assert!(!f.raise(1, cx));
    assert!(f.raise(2, cx), "one without a project still sounds");
    assert_eq!(cx.update(|cx| Notifier::badge(cx)), Some(2));
    // Unmuted, what came meanwhile stays quiet.
    f.rows(rows(false), cx);
    assert!(!f.raise(1, cx));
}

#[gpui::test]
fn only_what_needs_the_user_shows_a_banner_but_every_sound_plays(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx);
    let of = terminal(1, "a", "/a", chasm_protocol::TerminalKind::Shell);
    let Row::Terminal(shell) = &of else {
        unreachable!()
    };
    let shell = shell.id;
    let finished = alerting(1, Some("a"), AttentionReason::TurnCompleted {});
    let rows = |muted| vec![a(muted), of.clone(), finished.clone()];
    f.scope(BannerScope::Everything, cx);
    f.rows(rows(false), cx);
    assert_eq!(f.notice(shell, cx), (true, true));
    f.scope(BannerScope::NeedsYou, cx);
    assert_eq!(f.notice(shell, cx), (false, true));
    assert!(f.raise(1, cx), "a finish keeps its sound");
    f.scope(BannerScope::Everything, cx);
    f.rows(rows(true), cx);
    assert_eq!(f.notice(shell, cx), (false, false));
}
