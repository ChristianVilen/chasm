//! The window's side of a worktree's device, over what chasmd says of it.

use std::sync::atomic::{AtomicU32, Ordering};

use chasm_client::Event;
use chasm_protocol::{
    ActResult, Action, Created, DeviceAsk, DeviceBaseRow, DeviceBaseState, DeviceCommand,
    DeviceControl, DeviceDone, DeviceLease, DeviceLink, DevicePhase, DevicePool, DeviceProblem,
    DeviceRow, DeviceRun, DeviceStep, DeviceSystem, DeviceWait, DevicesSnapshot, Rejection,
    ServerMsg, SessionStatus, SubId, Topic, TopicSnapshot, WorktreeRef,
};
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};

use super::super::sidebar_view::tests::index_events;
use super::super::tests::{ack, id, last_acted};
use super::super::worktree_tests::{Start, agent, navigate, repo, shown};
use super::super::{PendingSheet, Shell};
use super::lease::{self, Asked, Lease, Offer};
use super::phase::Phase;
use super::tests::wait;
use crate::palette;
use crate::prefix::Cmd;
use crate::settings::Section;
use crate::sync::SyncHub;

pub(super) fn row(phase: DevicePhase) -> DeviceRow {
    DeviceRow {
        id: "d1".into(),
        worktree: repo(),
        base: Some("b1".into()),
        model: "iPhone 18".into(),
        system: "iOS 27.3".into(),
        udid: Some("U1".into()),
        phase,
        lease: Some(DeviceLease {
            since_ms: 1,
            session: None,
            profile: None,
        }),
        off: Vec::new(),
        memory_bytes: None,
        lost: false,
        unused: false,
        run: None,
        problem: None,
    }
}

fn base() -> DeviceBaseRow {
    DeviceBaseRow {
        id: "b1".into(),
        model: "iPhone 18".into(),
        system: "iOS 27.3".into(),
        apps: Vec::new(),
        state: DeviceBaseState::Ready { prepared_ms: 1 },
        clones: 1,
        problem: None,
    }
}

pub(super) fn all(devices: Vec<DeviceRow>) -> DevicesSnapshot {
    DevicesSnapshot {
        enabled: true,
        pool: DevicePool {
            limit: 1,
            fixed: true,
            next_bytes: None,
            new_bytes: None,
            total: 2,
            booted: 1,
            elsewhere: 0,
        },
        bases: vec![base()],
        devices,
        installed: vec![
            DeviceSystem {
                system: "iOS 26.5".into(),
                models: vec!["iPhone 17".into()],
            },
            DeviceSystem {
                system: "iOS 27.3".into(),
                models: vec![
                    "iPhone 18 Pro".into(),
                    "iPhone 18".into(),
                    "iPad Air".into(),
                ],
            },
        ],
        looked: true,
        ..DevicesSnapshot::default()
    }
}

fn unavailable() -> DeviceRow {
    DeviceRow {
        run: Some(DeviceRun {
            id: "r1".into(),
            profile: None,
            link: DeviceLink::Unavailable {
                why: "this build can't drive simulators".into(),
            },
            ask: None,
            control: None,
            locked: false,
        }),
        ..row(DevicePhase::Ready {})
    }
}

fn card(all: &DevicesSnapshot) -> lease::Card {
    let name = |w: &WorktreeRef| w.path.trim_start_matches('/').to_owned();
    match lease::of(all, &repo(), &Asked::default(), &name) {
        Lease::Held(card) => card,
        running => panic!("{running:?}"),
    }
}

fn other(path: &str, phase: DevicePhase) -> DeviceRow {
    DeviceRow {
        id: path.into(),
        worktree: WorktreeRef {
            path: path.into(),
            ..repo()
        },
        ..row(phase)
    }
}

#[test]
fn each_reason_to_wait_has_words_of_its_own_and_can_be_given_up() {
    let queued = |wait, position| {
        let mut all = all(vec![
            row(DevicePhase::Queued { position, wait }),
            other("/login", DevicePhase::Ready {}),
        ]);
        all.pool.elsewhere = 2;
        card(&all)
    };
    let waits = [
        DeviceWait::Slot {},
        DeviceWait::Elsewhere {},
        DeviceWait::Memory {},
        DeviceWait::Outage { retry_ms: 5 },
    ];
    let cards = waits.map(|wait| queued(wait, 1));
    for (at, card) in cards.iter().enumerate() {
        assert_eq!(card.offers.last(), Some(&Offer::Cancel), "{card:?}");
        assert!(card.hint.is_some());
        assert!(cards[..at].iter().all(|c| c.message != card.message));
    }
    // It says who has the place, and can take it back.
    assert!(
        cards[0]
            .hint
            .as_ref()
            .unwrap()
            .contains("the one for login is running")
    );
    assert_eq!(closes(&cards[0]), ["/login"]);
    assert_eq!(cards[0].offers[0].label(), "Close that device");
    // Chasm's own count too.
    let hint = cards[1].hint.as_ref().unwrap();
    assert!(hint.contains("keeps to 2 running simulators on the Mac, and 2 that aren't"));
    let third = queued(DeviceWait::Memory {}, 3);
    assert!(third.hint.unwrap().contains("2 others are ahead"));
}

#[test]
fn a_device_that_makes_room_is_what_is_waited_for() {
    let wait = DeviceWait::Slot {};
    let waits = |others: Vec<DeviceRow>| {
        let mut devices = vec![row(DevicePhase::Queued { position: 1, wait })];
        devices.extend(others);
        let mut all = all(devices);
        // The Mac has no room for more, whatever Chasm's own limit is.
        (all.pool.limit, all.pool.total, all.pool.elsewhere) = (2, 4, 3);
        card(&all)
    };
    // One that was deleted for this one has no row.
    let old = waits(Vec::new());
    assert_eq!(old.message, "Waiting for the old device to close");
    assert_eq!(old.offers, [Offer::Cancel]);
    let other = waits(vec![other("/login", DevicePhase::Stopping {})]);
    assert_eq!(other.message, "Waiting for another device to close");
    assert_eq!(other.hint.unwrap(), "The one for login is shutting down.");
}

/// The worktrees whose devices the card offers to close.
fn closes(card: &lease::Card) -> Vec<&str> {
    (card.offers.iter())
        .filter_map(|offer| match offer {
            Offer::CloseOther { worktree, .. } => Some(worktree.path.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn whatever_makes_room_can_be_closed_from_where_it_is_waited_for() {
    let agent = DeviceControl::Agent {
        session: "s1".into(),
    };
    let mut used = other("/login", DevicePhase::Ready {});
    used.run = Some(DeviceRun {
        link: DeviceLink::Connected {},
        control: Some(agent),
        ..unavailable().run.unwrap()
    });
    let waits = |wait, others: Vec<DeviceRow>| {
        let mut devices = vec![row(DevicePhase::Queued { position: 1, wait })];
        devices.extend(others);
        let mut all = all(devices);
        (all.pool.limit, all.pool.booted, all.pool.elsewhere) = (2, 2, 1);
        card(&all)
    };
    let free = || other("/checkout", DevicePhase::Ready {});
    let wait = DeviceWait::Slot {};

    // Several have the names they are told apart by.
    let two = waits(wait, vec![used.clone(), free()]);
    assert_eq!(closes(&two), ["/login", "/checkout"]);
    assert_eq!(two.offers[1].label(), "Close the one for checkout");
    assert_ne!(two.offers[0].id(), two.offers[1].id());
    assert_eq!(
        two.hint.unwrap(),
        "Chasm runs 2 devices at a time, and those for login and checkout are. \
         An agent is using the one for login."
    );
    // One that closes is no choice, nor is one that waits itself.
    let closing = other("/old", DevicePhase::Stopping {});
    let queued = other("/next", DevicePhase::Queued { position: 2, wait });
    let left = waits(wait, vec![closing.clone(), queued, free()]);
    assert_eq!(closes(&left), ["/checkout"]);

    // Closing one frees memory too, and a place among all simulators.
    for wait in [DeviceWait::Memory {}, DeviceWait::Elsewhere {}] {
        let one = waits(wait, vec![used.clone()]);
        assert_eq!(closes(&one), ["/login"]);
        let hint = one.hint.unwrap();
        assert!(
            hint.ends_with(
                " Closing the device for login, which an agent is using, makes room too."
            ),
            "{hint}"
        );
        assert_eq!(closes(&waits(wait, vec![used.clone(), free()])).len(), 2);
        let none = waits(wait, vec![closing.clone()]);
        assert_eq!(none.offers, [Offer::Cancel]);
        assert!(!none.hint.unwrap().contains("Closing"));
    }
}

#[test]
fn what_a_device_takes_is_told_only_once_it_is_known() {
    let mut all = all(Vec::new());
    assert!(card(&all).hint.unwrap().contains("takes gigabytes of"));
    // One of another kind may wait.
    all.pool.next_bytes = Some(5 << 30);
    all.pool.new_bytes = Some(5 << 29);
    assert!(card(&all).hint.unwrap().contains("takes about 2.5 GB of"));
}

#[test]
fn a_normal_state_is_no_trouble() {
    use lease::Tone;
    let mut off = row(DevicePhase::Off {});
    assert_eq!(card(&all(vec![off.clone()])).tone, Tone::Idle);
    off.problem = Some(DeviceProblem {
        message: "the simulator couldn't boot".into(),
        hint: "Run `chasm device open`".into(),
        ..DeviceProblem::default()
    });
    let shut = card(&all(vec![off]));
    assert!(shut.message.starts_with("The simulator"));
    assert_eq!(shut.hint.unwrap(), "Run chasm device open.");
    assert_eq!(shut.offers, [Offer::Open]);

    let unseen = card(&all(vec![unavailable()]));
    assert_eq!(unseen.tone, Tone::Runs);
    assert_eq!(unseen.offers, [Offer::Reopen]);

    let base = DevicePhase::Starting {
        step: DeviceStep::Base {},
        since_ms: 1000,
        detail: None,
    };
    let step = card(&all(vec![row(base)]));
    // A base asked for first holds the device back in the queue instead.
    let wait = DeviceWait::Slot {};
    let mut queued = all(vec![row(DevicePhase::Queued { position: 1, wait })]);
    queued.bases[0].state = DeviceBaseState::Preparing { since_ms: 1000 };
    let preparing = card(&queued);
    assert_eq!(preparing, step);
    assert!(preparing.hint.unwrap().contains("a minute or more"));
    let clock = preparing.clock.unwrap();
    assert_eq!(clock.says(72_000).unwrap(), "1m 11s");
    // Nobody reads a count of a few seconds.
    assert_eq!(clock.says(10_000), None);
}

#[test]
fn the_kinds_start_with_what_is_likeliest() {
    let names = |all: &DevicesSnapshot, worktree: Option<&WorktreeRef>| {
        let kinds = lease::kinds(all, worktree);
        (kinds.into_iter())
            .map(|k| (format!("{} {}", k.model, k.system), k.replaces.is_some()))
            .collect::<Vec<_>>()
    };
    let mut fresh = all(Vec::new());
    fresh.bases.clear();
    let kinds = names(&fresh, None);
    // The newest plain iPhone, then the newest system down.
    assert_eq!(kinds[0].0, "iPhone 18 iOS 27.3");
    assert_eq!(kinds.last().unwrap().0, "iPhone 17 iOS 26.5");
    assert_eq!(kinds.len(), 4);
    // A worktree's simulator stays of its kind until it is deleted.
    let has = names(&all(vec![row(DevicePhase::Off {})]), Some(&repo()));
    assert_eq!(has.len(), 4);
    assert_eq!(has.iter().filter(|(_, replaces)| !replaces).count(), 1);
    assert_eq!(has[0], ("iPhone 18 iOS 27.3".into(), false));
}

fn serve(all: DevicesSnapshot, cx: &mut VisualTestContext) {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let handle = hub.handle(&Topic::Devices {}).unwrap();
        // Each a new subscription, or a snapshot would need the next number.
        static NEXT: AtomicU32 = AtomicU32::new(9000);
        let sub = SubId(NEXT.fetch_add(1, Ordering::SeqCst));
        let seq = 0;
        let body = TopicSnapshot::Devices {
            snapshot: Box::new(all),
        };
        let msg = ServerMsg::Snapshot { sub, seq, body };
        let events = vec![
            Event::Resubscribed { handle, sub },
            Event::Topic { handle, msg },
        ];
        hub.apply_events(events, cx);
    });
    cx.run_until_parked();
}

/// The shell of a server neither follows the devices of this machine nor
/// asks the server for any.
#[gpui::test]
fn a_servers_shell_has_no_devices(cx: &mut TestAppContext) {
    use crate::hosts::{HostRegistry, ServerId, ServerRecord};
    let registry = cx.update(HostRegistry::init_offline);
    let server = registry.update(cx, |hosts, cx| {
        let id = ServerId::parse("srv").unwrap();
        let record = ServerRecord::new(id, "build-box", "dev@build", "store", "stable");
        hosts.attach_remote_offline(record, cx).unwrap()
    });
    let there = server.hub().clone();
    let home = tempfile::tempdir().unwrap();
    let channel = chasm_core::channel::Channel::parse("test-no-devices").unwrap();
    let paths = chasm_core::channel::ChannelPaths::new(channel, home.path(), u32::MAX);
    let (shell, cx) =
        cx.add_window_view(|window, cx| Shell::new_for_host(server, paths, true, window, cx));
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let _here = hub.update(cx, |hub, cx| hub.acquire(Topic::Devices {}, cx));
    serve(all(vec![row(DevicePhase::Ready {})]), cx);
    assert!(there.read_with(cx, |hub, _| hub.handle(&Topic::Devices {}).is_none()));
    shell.update_in(cx, |shell, window, cx| {
        assert!(!shell.devices_on(cx));
        let why = shell.device_blocked(cx).unwrap();
        assert!(why.contains("server"), "{why}");
        assert!(shell.drive_device(&["booting"], window, cx).is_err());
    });
}

fn run(shell: &Entity<Shell>, cmd: Cmd, cx: &mut VisualTestContext) {
    shell.update_in(cx, |s, window, cx| s.run(cmd, window, cx));
    cx.run_until_parked();
}

fn is_shown(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
    let shown = shell.read_with(cx, |s, cx| s.device_shown(cx));
    assert_eq!(cx.debug_bounds("device-screen").is_some(), shown);
    shown
}

fn asked(cx: &mut VisualTestContext) -> Option<(chasm_protocol::ActionId, DeviceCommand)> {
    let (id, action) = last_acted(cx, |a| matches!(a, Action::Device(_)))?;
    match action {
        Action::Device(call) => {
            assert_eq!((call.worktree, call.from), (Some(repo()), None));
            Some((id, call.command))
        }
        _ => None,
    }
}

fn phase(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Phase {
    shell.read_with(cx, |s, cx| s.devices.panes[&repo()].read(cx).phase())
}

fn done(id: &str) -> ActResult {
    ActResult::Done {
        created: Some(Created::Device(DeviceDone {
            id: id.into(),
            ..DeviceDone::default()
        })),
        draft_rev: None,
    }
}

#[gpui::test]
fn while_devices_are_off_nothing_leads_to_them(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, Start::Placed);
    serve(DevicesSnapshot::default(), cx);
    run(&shell, Cmd::ToggleDevice, cx);
    assert!(!is_shown(&shell, cx));
    shell.read_with(cx, |s, cx| {
        assert!(s.device_blocked(cx).unwrap().contains("devices.enabled"));
        assert!(s.device_marks(cx).is_empty());
        let origin = s.palette_origin(false, cx);
        let items = s.palette_items(&origin, cx);
        assert!(items.iter().all(|i| !i.name.ends_with("-device")));
    });
    // But for where they are turned on.
    let settings = palette::device_settings_item();
    for word in ["ios", "iphone", "simulator", "devices"] {
        assert!(palette::matches(&settings, word).is_some(), "{word}");
    }
    shell.update_in(cx, |s, window, cx| {
        let origin = s.palette_origin(false, cx);
        assert!(s.palette_items(&origin, cx).contains(&settings));
        s.run_item(&settings, window, cx);
        let page = &s.settings.as_ref().unwrap().view;
        assert_eq!(page.read(cx).section(), Section::Devices);
        s.close_page(cx);
    });
    // Turned off, a pane that was open goes, and is back once they are on.
    serve(all(vec![unavailable()]), cx);
    run(&shell, Cmd::ToggleDevice, cx);
    assert!(is_shown(&shell, cx));
    serve(DevicesSnapshot::default(), cx);
    assert!(!is_shown(&shell, cx));
}

#[gpui::test]
fn the_button_is_there_for_device_projects_and_for_devices(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, Start::Placed);
    let has_button =
        |cx: &mut VisualTestContext| shell.update(cx, |s, cx| s.device_button(id(1), cx).is_some());
    // They are turned on while the app runs.
    serve(DevicesSnapshot::default(), cx);
    assert!(!has_button(cx));
    // Also while the project hasn't been looked at yet.
    serve(all(Vec::new()), cx);
    assert!(!has_button(cx));
    // The palette leads to one all the same.
    shell.read_with(cx, |s, cx| {
        assert_eq!(s.device_blocked(cx), None);
        let origin = s.palette_origin(false, cx);
        let items = s.palette_items(&origin, cx);
        assert!(items.iter().any(|i| i.name == "toggle-device"));
        assert!(items.iter().any(|i| i.name == "choose-device"));
    });
    let builds = |project: &str| DevicesSnapshot {
        projects: vec![chasm_protocol::ProjectId(project.into())],
        ..all(Vec::new())
    };
    serve(builds("another"), cx);
    assert!(!has_button(cx));
    serve(builds(&repo().project.0), cx);
    assert!(has_button(cx));
    // One that is off, in a project that isn't for them.
    serve(all(vec![row(DevicePhase::Off {})]), cx);
    assert!(has_button(cx));
    serve(all(vec![other("/login", DevicePhase::Ready {})]), cx);
    assert!(!has_button(cx));
}

#[gpui::test]
fn a_device_opens_without_a_question_when_one_can_be_guessed(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, Start::Placed);
    // The kind used last.
    serve(all(Vec::new()), cx);
    run(&shell, Cmd::ToggleDevice, cx);
    let (id, command) = asked(cx).unwrap();
    assert_eq!(command, DeviceCommand::Open { base: None });
    assert!(is_shown(&shell, cx));
    let Phase::Coming(card) = phase(&shell, cx) else {
        panic!()
    };
    assert_eq!(card.tone, lease::Tone::Busy);
    // Refused, the pane says why and offers another try.
    let problem = DeviceProblem {
        message: "no iOS Simulator is installed".into(),
        hint: "Install one".into(),
        ..DeviceProblem::default()
    };
    let reason = Rejection::Device(problem);
    ack(cx, id, ActResult::Rejected { reason });
    let Phase::Held(card) = phase(&shell, cx) else {
        panic!()
    };
    assert_eq!(card.message, "No iOS Simulator is installed");
    let again = cx.debug_bounds("device-open").unwrap().center();
    cx.simulate_click(again, Modifiers::none());
    assert_ne!(asked(cx).unwrap().0, id);

    // One that runs is only shown.
    run(&shell, Cmd::ToggleDevice, cx);
    let before = asked(cx);
    serve(all(vec![unavailable()]), cx);
    run(&shell, Cmd::ToggleDevice, cx);
    assert!(is_shown(&shell, cx));
    assert_eq!(asked(cx), before);
}

#[gpui::test]
fn a_device_can_be_called_off_from_the_click_on(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, Start::Placed);
    serve(all(Vec::new()), cx);
    let opens = |cx: &mut VisualTestContext| {
        run(&shell, Cmd::ToggleDevice, cx);
        let (id, command) = asked(cx).unwrap();
        assert_eq!(command, DeviceCommand::Open { base: None });
        id
    };
    let message = |cx: &mut VisualTestContext| match phase(&shell, cx) {
        Phase::Coming(card) | Phase::Held(card) => card.message.to_string(),
        other => panic!("{other:?}"),
    };
    let id = opens(cx);
    let cancel = cx.debug_bounds("device-cancel").unwrap().center();
    cx.simulate_click(cancel, Modifiers::none());
    // chasmd is asked once it has something to close, and never again shows
    // it as starting.
    assert_eq!(asked(cx).unwrap().0, id);
    assert_eq!(message(cx), "Closing iPhone 18");
    ack(cx, id, done("d1"));
    let (closed, command) = asked(cx).unwrap();
    assert_eq!(command, DeviceCommand::Close { delete: false });
    ack(cx, closed, done("d1"));
    for phase in [queued(), DevicePhase::Stopping {}] {
        assert_eq!(message(cx), "Closing iPhone 18");
        serve(all(vec![row(phase)]), cx);
    }
    assert_eq!(message(cx), "Closing iPhone 18");
    serve(all(vec![row(DevicePhase::Off {})]), cx);
    assert_eq!(message(cx), "iPhone 18 is closed");

    // One chasmd has is off for the user at once too, and starts anew.
    serve(all(vec![row(queued())]), cx);
    let cancel = cx.debug_bounds("device-cancel").unwrap().center();
    cx.simulate_click(cancel, Modifiers::none());
    assert_eq!(message(cx), "Closing iPhone 18");
    serve(all(vec![row(queued())]), cx);
    assert_eq!(message(cx), "Closing iPhone 18");
    serve(all(vec![row(DevicePhase::Off {})]), cx);
    assert_eq!(message(cx), "iPhone 18 is closed");
    serve(all(vec![row(queued())]), cx);
    assert_ne!(message(cx), "Closing iPhone 18");
    serve(all(Vec::new()), cx);

    // Agreed to, it is on its way until it is seen there.
    run(&shell, Cmd::ToggleDevice, cx);
    let id = opens(cx);
    ack(cx, id, done("d1"));
    assert_eq!(message(cx), "Starting iPhone 18");
    serve(all(vec![row(queued())]), cx);
    serve(all(vec![row(DevicePhase::Off {})]), cx);
    assert_eq!(message(cx), "iPhone 18 is closed");
}

#[test]
fn why_a_device_stopped_is_told() {
    let lost = DeviceRow {
        lost: true,
        ..row(DevicePhase::Stopping {})
    };
    let lost = card(&all(vec![lost]));
    assert_eq!(lost.message, "iPhone 18 stopped. Finding out why…");
    assert_eq!(lost.tone, lease::Tone::Closing);
    let unused = DeviceRow {
        unused: true,
        ..row(DevicePhase::Off {})
    };
    let unused = card(&all(vec![unused]));
    assert_eq!(
        unused.message,
        "iPhone 18 closed after 10 minutes without use"
    );
    assert_eq!(
        (unused.tone, unused.offers),
        (lease::Tone::Idle, vec![Offer::Open])
    );
}

fn failed() -> DeviceRow {
    DeviceRow {
        problem: Some(DeviceProblem {
            message: "the simulator didn't boot in time".into(),
            hint: "Try again".into(),
            start_over: true,
            ..DeviceProblem::default()
        }),
        ..row(DevicePhase::Off {})
    }
}

#[test]
fn starting_over_says_what_is_lost() {
    let made = DeviceRow {
        udid: Some("U".into()),
        ..failed()
    };
    let loses = card(&all(vec![made]));
    assert!(loses.hint.unwrap().contains("deleted then, with its apps"));
    assert_eq!(
        loses.offers,
        [Offer::Open, Offer::StartOver { loses: true }]
    );
    let unmade = DeviceRow {
        udid: None,
        ..failed()
    };
    let new = card(&all(vec![unmade]));
    assert_eq!(new.hint.unwrap(), "Try again.");
    assert_eq!(new.offers, [Offer::StartOver { loses: false }]);
}

#[gpui::test]
fn starting_over_deletes_the_device_only_once_another_can_be_made(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, Start::Placed);
    let made = DeviceRow {
        udid: Some("U".into()),
        base: Some("b1".into()),
        ..failed()
    };
    let mut told = all(vec![made]);
    told.bases[0].id = "b1".into();
    serve(told.clone(), cx);
    shell.update_in(cx, |s, _, cx| s.show_device(&repo(), cx));
    cx.run_until_parked();
    let press = |cx: &mut VisualTestContext| {
        let over = cx.debug_bounds("device-start-over").unwrap().center();
        cx.simulate_click(over, Modifiers::none());
        asked(cx).unwrap()
    };
    // Its base is there.
    let (id, command) = press(cx);
    assert_eq!(command, DeviceCommand::Close { delete: true });
    ack(cx, id, done("d1"));
    let base = Some("b1".into());
    let (id, command) = asked(cx).unwrap();
    assert_eq!(command, DeviceCommand::Open { base });
    ack(cx, id, done("d2"));

    // Without it, one is made first. If none can be, the device stays.
    told.bases.clear();
    serve(told, cx);
    let (id, command) = press(cx);
    assert!(matches!(command, DeviceCommand::AddBase { .. }));
    let reason = Rejection::Device(DeviceProblem {
        message: "no space".into(),
        hint: String::new(),
        ..DeviceProblem::default()
    });
    ack(cx, id, ActResult::Rejected { reason });
    assert_eq!(asked(cx).unwrap().0, id);
    let (id, _) = press(cx);
    ack(cx, id, done("b9"));
    let (id, command) = asked(cx).unwrap();
    assert_eq!(command, DeviceCommand::Close { delete: true });
    ack(cx, id, done("d1"));
    let base = Some("b9".into());
    assert_eq!(asked(cx).unwrap().1, DeviceCommand::Open { base });
}

#[gpui::test]
fn a_device_that_cannot_be_shown_is_closed_and_opened_at_once(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, Start::Placed);
    serve(all(vec![unavailable()]), cx);
    shell.update_in(cx, |s, _, cx| s.show_device(&repo(), cx));
    cx.run_until_parked();
    let press = |cx: &mut VisualTestContext| {
        let again = cx.debug_bounds("device-reopen").unwrap().center();
        cx.simulate_click(again, Modifiers::none());
        asked(cx).unwrap()
    };
    // One that can't be closed isn't opened.
    let (id, command) = press(cx);
    assert_eq!(command, DeviceCommand::Close { delete: false });
    let reason = Rejection::Device(DeviceProblem::default());
    ack(cx, id, ActResult::Rejected { reason });
    assert_eq!(asked(cx).unwrap().0, id);

    let (id, _) = press(cx);
    ack(cx, id, done("d1"));
    let open = DeviceCommand::Open { base: None };
    assert_eq!(asked(cx).unwrap().1, open);
}

#[gpui::test]
fn without_a_kind_to_go_by_the_user_chooses(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, Start::Placed);
    cx.update(|_, cx| crate::shell::init(cx));
    let mut fresh = all(Vec::new());
    fresh.bases.clear();
    serve(fresh, cx);
    run(&shell, Cmd::ToggleDevice, cx);
    assert!(!is_shown(&shell, cx) && asked(cx).is_none());
    cx.simulate_input("ipad");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let (id, command) = asked(cx).unwrap();
    assert_eq!(
        command,
        DeviceCommand::AddBase {
            model: Some("iPad Air".into()),
            system: Some("iOS 27.3".into()),
            apps: Vec::new(),
        }
    );
    assert!(is_shown(&shell, cx));
    ack(cx, id, done("b9"));
    let base = Some("b9".into());
    assert_eq!(asked(cx).unwrap().1, DeviceCommand::Open { base });
}

#[gpui::test]
fn another_kind_takes_the_place_of_the_device_once_the_user_agrees(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, Start::Placed);
    cx.update(|_, cx| {
        crate::shell::init(cx);
        crate::shell::init_replace_device(cx);
    });
    let mut told = all(vec![row(DevicePhase::Off {})]);
    let ready = DeviceBaseRow {
        id: "b2".into(),
        model: "iPhone 17".into(),
        system: "iOS 26.5".into(),
        ..base()
    };
    told.bases.push(ready);
    serve(told.clone(), cx);
    let enter = |cx: &mut VisualTestContext| {
        cx.simulate_keystrokes("enter");
        let keystroke = gpui::Keystroke::parse("enter").unwrap();
        cx.simulate_event(gpui::KeyUpEvent { keystroke });
        cx.run_until_parked();
    };
    let choose = |what: &str, cx: &mut VisualTestContext| {
        run(&shell, Cmd::ChooseDevice, cx);
        cx.simulate_input(what);
        enter(cx);
    };
    let asks = |cx: &mut VisualTestContext| cx.debug_bounds("replace-device-confirm").is_some();
    // Nothing goes before the user agrees.
    choose("iphone 17", cx);
    assert!(asks(cx) && asked(cx).is_none());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!asks(cx) && asked(cx).is_none());

    choose("iphone 17", cx);
    let confirm = cx.debug_bounds("replace-device-confirm").unwrap().center();
    cx.simulate_click(confirm, Modifiers::none());
    cx.run_until_parked();
    assert!(!asks(cx) && is_shown(&shell, cx));
    let (id, command) = asked(cx).unwrap();
    assert_eq!(command, DeviceCommand::Close { delete: true });
    ack(cx, id, done("d1"));
    let base = Some("b2".into());
    let (id, command) = asked(cx).unwrap();
    assert_eq!(command, DeviceCommand::Open { base });
    ack(cx, id, done("d2"));

    // A kind that is new is taken on before the device goes.
    choose("ipad", cx);
    enter(cx);
    let (id, command) = asked(cx).unwrap();
    assert!(matches!(command, DeviceCommand::AddBase { .. }));
    ack(cx, id, done("b9"));
    let (id, command) = asked(cx).unwrap();
    assert_eq!(command, DeviceCommand::Close { delete: true });
    ack(cx, id, done("d1"));

    // A device the user wasn't told of stays.
    choose("iphone 17", cx);
    told.devices[0].id = "d7".into();
    serve(told, cx);
    enter(cx);
    let base = Some("b2".into());
    assert_eq!(asked(cx).unwrap().1, DeviceCommand::Open { base });
}

#[test]
fn replacing_a_device_says_what_is_lost_and_who_has_it() {
    let mut told = all(vec![by_agent(DevicePhase::Ready {}, 1)]);
    let old = |told: &DevicesSnapshot| {
        let kind = lease::kinds(told, Some(&repo())).pop().unwrap();
        let old = kind.replaces.clone().unwrap();
        (super::replace::says(&old, &kind), old.in_use)
    };
    let (says, _) = old(&told);
    assert!(says.starts_with("This worktree's iPhone 18 with iOS 27.3 is deleted, with its apps"));
    assert!(says.ends_with("iPhone 17 with iOS 26.5 opens in its place."));
    told.devices[0].run = Some(DeviceRun {
        control: Some(chasm_protocol::DeviceControl::Agent {
            session: Default::default(),
        }),
        ..unavailable().run.unwrap()
    });
    let (says, in_use) = old(&told);
    assert!(
        in_use && says.ends_with("An agent is using iPhone 18 now."),
        "{says}"
    );
}

#[gpui::test]
fn an_agent_uses_a_device_only_while_its_turn_runs(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, Start::Placed);
    let mut told = all(vec![row(DevicePhase::Ready {})]);
    told.devices[0].run = Some(DeviceRun {
        control: Some(DeviceControl::Agent {
            session: id::<chasm_model::SessionId>(0).to_string(),
        }),
        ..unavailable().run.unwrap()
    });
    serve(told, cx);
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let turns = [
        (SessionStatus::Idle {}, false),
        (SessionStatus::Working {}, true),
        // It waits for the user's answer.
        (SessionStatus::Blocked {}, true),
        (SessionStatus::Idle {}, false),
    ];
    for (seq, (status, in_use)) in turns.into_iter().enumerate() {
        hub.update(cx, |hub, cx| {
            let index = hub.handle(&Topic::Index {}).unwrap();
            let rows = vec![agent(0, status.clone())];
            hub.apply_events(index_events(index, false, seq as u64 + 1, rows), cx);
        });
        cx.run_until_parked();
        shell.update(cx, |s, cx| {
            let (kinds, _) = s.device_kinds(cx);
            let other = kinds.iter().find(|kind| kind.replaces.is_some()).unwrap();
            s.open_kind(other, cx);
            let Some(PendingSheet::ReplaceDevice { old, .. }) = s.pending_sheet.take() else {
                panic!("nothing is asked")
            };
            assert_eq!(old.in_use, in_use, "{status:?}");
        });
    }
}

/// The tab's and the chat header's spinners are behind a device or a page
/// over the tabs. The sidebar's isn't.
#[gpui::test]
fn no_spinner_shows_through_what_is_maximised(cx: &mut TestAppContext) {
    let (shell, cx) = chatting(cx);
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        let rows = vec![agent(0, SessionStatus::Working {})];
        hub.apply_events(index_events(index, false, 1, rows), cx);
    });
    serve(all(vec![unavailable()]), cx);
    let spinners =
        |cx: &mut VisualTestContext| cx.update(|_, cx| crate::icons::visible_spinners(cx));
    let maximise = |cx: &mut VisualTestContext| {
        let beside = spinners(cx);
        assert!(beside > 1, "only {beside} beside the chat");
        run(&shell, Cmd::MaximiseBrowser, cx);
        assert!(shell.read_with(cx, |s, _| s.beside_maximised()));
        assert_eq!(spinners(cx), 1, "maximised");
        run(&shell, Cmd::MaximiseBrowser, cx);
        assert_eq!(spinners(cx), beside, "restored");
    };
    shell.update(cx, |s, cx| s.show_device(&repo(), cx));
    cx.run_until_parked();
    assert!(is_shown(&shell, cx));
    maximise(cx);
    // Windows has no web previews.
    if !cfg!(windows) {
        let chat = shell.read_with(cx, |s, _| s.chat_beside_device().unwrap());
        shell.update_in(cx, |s, window, cx| s.open_browser(chat, window, cx));
        cx.run_until_parked();
        shell.read_with(cx, |s, cx| assert!(s.browser_open(chat, cx)));
        maximise(cx);
    }
}

#[gpui::test]
fn hiding_the_pane_leaves_the_device_and_offers_to_close_it(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, Start::Placed);
    // One there was before the app started shows by its marks alone.
    serve(all(vec![unavailable()]), cx);
    assert!(!is_shown(&shell, cx));
    shell.read_with(cx, |s, cx| {
        assert_eq!(s.device_marks(cx)[&repo()].0, lease::Mark::Runs)
    });

    run(&shell, Cmd::ToggleDevice, cx);
    assert!(is_shown(&shell, cx));
    // Its way out is whole however narrow the pane is.
    let whole = cx.update(|window, _| window.viewport_size());
    cx.simulate_resize(gpui::size(gpui::px(820.), gpui::px(600.)));
    cx.run_until_parked();
    let (hide, strip) = ["device-hide", "device-strip"]
        .map(|id| cx.debug_bounds(id).unwrap())
        .into();
    assert!(hide.right() < strip.right(), "{hide:?} in {strip:?}");
    cx.simulate_resize(whole);
    cx.run_until_parked();
    let hide = cx.debug_bounds("device-hide").unwrap().center();
    cx.simulate_click(hide, Modifiers::none());
    cx.run_until_parked();
    assert!(!is_shown(&shell, cx) && asked(cx).is_none());
    shell.update(cx, |s, cx| {
        let toast = s.toasts.toasts.iter().last().unwrap();
        assert!(toast.text.contains("iPhone 18 is still running"));
        assert!(toast.text.contains("closes after 10 minutes"));
        let id = toast.id;
        s.take_toast_action(id, cx);
    });
    cx.run_until_parked();
    let close = DeviceCommand::Close { delete: false };
    assert_eq!(asked(cx).unwrap().1, close);

    // Closed by whoever, there is nothing left to close or mark.
    serve(all(vec![row(DevicePhase::Off {})]), cx);
    shell.read_with(cx, |s, cx| {
        assert!(s.device_marks(cx).is_empty());
        assert!(s.device_close_blocked(cx).is_some());
    });
}

#[gpui::test]
fn a_hidden_pane_comes_back_as_it_was(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, Start::Placed);
    serve(all(vec![unavailable()]), cx);
    let pane = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        shell.read_with(cx, |s, _| s.devices.panes.get(&repo()).cloned())
    };
    run(&shell, Cmd::ToggleDevice, cx);
    let before = pane(cx).unwrap();
    assert!(before.read_with(cx, |p, _| p.shown));
    run(&shell, Cmd::ToggleDevice, cx);
    assert!(!is_shown(&shell, cx));
    // It costs nothing meanwhile, and hears of its device.
    assert!(before.read_with(cx, |p, _| !p.shown));
    serve(all(vec![row(DevicePhase::Off {})]), cx);
    assert!(before.read_with(cx, |p, _| matches!(p.phase(), Phase::Held(_))));
    serve(all(vec![unavailable()]), cx);
    run(&shell, Cmd::ToggleDevice, cx);
    assert!(is_shown(&shell, cx));
    assert_eq!(pane(cx), Some(before.clone()));
    assert!(before.read_with(cx, |p, _| p.shown));
}

#[gpui::test]
fn opening_a_device_leaves_the_past(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, Start::Placed);
    serve(all(vec![row(DevicePhase::Off {})]), cx);
    run(&shell, Cmd::ToggleDevice, cx);
    let pane = shell.read_with(cx, |s, _| s.devices.panes[&repo()].clone());
    // A thread of its own reads the recording.
    cx.executor().allow_parking();
    pane.update(cx, |p, cx| p.pretend_past(cx));
    run(&shell, Cmd::ToggleDevice, cx);
    assert!(!is_shown(&shell, cx));
    assert!(pane.read_with(cx, |p, _| p.looking_back()));
    run(&shell, Cmd::ToggleDevice, cx);
    assert!(is_shown(&shell, cx));
    assert!(pane.read_with(cx, |p, _| !p.looking_back()));
}

#[gpui::test]
fn an_open_pane_is_kept_and_comes_back_without_starting_a_device(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, Start::Placed);
    serve(all(vec![unavailable()]), cx);
    run(&shell, Cmd::ToggleDevice, cx);
    // One save at a time: the one before may be on its way.
    let kept = |cx: &mut VisualTestContext| {
        last_acted(cx, |a| matches!(a, Action::SetUiState { .. })).unwrap()
    };
    let (first, _) = kept(cx);
    let saved = ActResult::Done {
        created: None,
        draft_rev: None,
    };
    ack(cx, first, saved);
    let (_, Action::SetUiState { ui_state, .. }) = kept(cx) else {
        panic!()
    };
    // As another window reads it, with the device closed meanwhile.
    shell.update(cx, |s, cx| {
        s.devices.panes.clear();
        s.devices.opened = super::Opened::parse(Some(&ui_state));
        cx.notify();
    });
    serve(all(vec![row(DevicePhase::Off {})]), cx);
    assert!(is_shown(&shell, cx) && asked(cx).is_none());
    // The worktree goes, and its pane with it.
    shell.update(cx, |s, _| {
        s.all = Default::default();
        s.forget_gone_devices();
        assert!(s.devices.panes.is_empty() && !s.devices.opened.contains(&repo()));
    });
}

#[test]
fn a_device_an_agent_asks_for_is_marked_wherever_the_user_is() {
    let mut row = unavailable();
    let run = row.run.as_mut().unwrap();
    run.control = Some(chasm_protocol::DeviceControl::User {});
    run.ask = Some(DeviceAsk {
        session: "01JEB6Q9X1Y2Z3A4B5C6D7E8G0".parse().unwrap(),
        why: "check the banner".into(),
        since_ms: 1,
    });
    let (mark, says) = lease::mark(&row).unwrap();
    assert_eq!(mark, lease::Mark::Asked);
    assert_eq!(says, "An agent asks for iPhone 18");
}

#[gpui::test]
fn what_a_device_gives_goes_to_the_chat_it_is_for(cx: &mut TestAppContext) {
    use chasm_core::channel::{Channel, ChannelPaths};

    let home = tempfile::tempdir().unwrap();
    let (shell, cx) = shown(cx, Start::Placed);
    cx.update(|_, cx| {
        let channel = Channel::parse("dev-device-chat").unwrap();
        crate::chat::attachments::init(ChannelPaths::new(channel, home.path(), 501), cx);
    });
    serve(all(vec![unavailable()]), cx);
    run(&shell, Cmd::ToggleDevice, cx);
    let pane = shell.read_with(cx, |s, cx| {
        let pane = s.devices.panes[&repo()].clone();
        assert_eq!(pane.read(cx).chat_id(), s.chat_beside_device());
        pane
    });
    navigate(&shell, cx, 0);
    let first = shell.read_with(cx, |s, _| s.chat_beside_device().unwrap());
    // The user goes on to another chat before the picture is there.
    navigate(&shell, cx, 1);
    let second = shell.read_with(cx, |s, _| s.chat_beside_device().unwrap());
    assert_ne!(first, second);
    pane.update(cx, |_, cx| {
        let picture = (Vec::new(), "shot.png".to_owned());
        cx.emit(super::DeviceEvent::Attach(
            Some(first),
            picture.0,
            picture.1,
        ));
        cx.emit(super::DeviceEvent::Send(
            Some(first),
            Box::new(super::MomentNote {
                still: None,
                text: "a moment".into(),
            }),
        ));
        let actions = crate::actions::Actions::global(cx);
        cx.defer(move |cx| {
            let actions = actions.read(cx);
            assert!(actions.importing(first) && !actions.importing(second));
        });
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        let toast = s.toasts.toasts.iter().last().unwrap();
        assert!(toast.text.starts_with("Added to your message in "));
    });
}

#[gpui::test]
fn a_pane_stays_open_while_a_new_chasmd_reads_the_worktrees(cx: &mut TestAppContext) {
    use super::super::sidebar_view::tests::index_events;
    use crate::sidebar::model::tests::{project, worktree};

    let (shell, cx) = shown(cx, Start::Placed);
    serve(all(vec![unavailable()]), cx);
    run(&shell, Cmd::ToggleDevice, cx);
    let pane = shell.read_with(cx, |s, _| s.devices.panes[&repo()].clone());
    let index = |rows, seq, cx: &mut VisualTestContext| {
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        hub.update(cx, |hub, cx| {
            let index = hub.handle(&Topic::Index {}).unwrap();
            hub.apply_events(index_events(index, true, seq, rows), cx);
        });
        cx.run_until_parked();
    };
    // Its projects come out of its database, their worktrees from git.
    let mut unread = project("p", "Repo", "/repo");
    if let chasm_protocol::Row::Project(p) = &mut unread {
        p.worktrees_unread = true;
    }
    index(vec![unread], 1, cx);
    let kept = |s: &Shell| s.devices.panes.get(&repo()) == Some(&pane);
    shell.read_with(cx, |s, _| {
        assert!(s.all.worktree(&repo()).is_some());
        assert!(kept(s));
    });
    let main = worktree("p", "/repo", Some("main"), true);
    index(vec![project("p", "Repo", "/repo"), main], 2, cx);
    assert!(is_shown(&shell, cx));
    shell.read_with(cx, |s, _| assert!(kept(s)));
    // Another is read, and this one isn't there.
    let other = worktree("p", "/other", Some("main"), true);
    index(vec![project("p", "Repo", "/repo"), other], 3, cx);
    shell.read_with(cx, |s, _| assert!(s.devices.panes.is_empty()));
}

/// A shell showing agent 0's chat in a tab of the worktree.
fn chatting(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    let (shell, cx) = super::super::sidebar_view::tests::mount(cx);
    chat_in(None, cx);
    (shell, cx)
}

/// Has chasmd tell the window of agent 0's chat in a tab of the worktree,
/// and of what an earlier window kept.
fn chat_in(kept: Option<String>, cx: &mut VisualTestContext) {
    use super::super::tests::{serve_chats, workspace_events};
    use super::super::worktree_tests::agent;
    use crate::sidebar::model::tests::{project, worktree};
    use chasm_protocol::layout::{
        Binding, LayoutRev, Node, Window, WorkspaceSelection, WorktreeLayout,
    };
    use chasm_protocol::{Row, SessionStatus};

    let mut layout = WorktreeLayout::new(repo(), LayoutRev(1));
    layout.windows.push(Window {
        id: id(50),
        name: None,
        root: Node::leaf(id(1), Binding::Agent { session: id(0) }),
        selected: id(1),
        zoomed: false,
    });
    layout.active = Some(id(50));
    let selected = WorkspaceSelection {
        rev: LayoutRev(1),
        worktree: Some(repo()),
    };
    let layout = vec![
        Row::WorktreeLayout(layout),
        Row::WorkspaceSelection(selected),
    ];
    let rows = vec![
        project("p", "Repo", "/repo"),
        worktree("p", "/repo", Some("main"), true),
        agent(0, SessionStatus::Idle {}),
        agent(1, SessionStatus::Idle {}),
    ];
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let mut workspace = workspace_events(cx, 0, layout);
    for event in &mut workspace {
        if let Event::Topic { msg, .. } = event
            && let ServerMsg::Snapshot { body, .. } = msg
            && let TopicSnapshot::Workspace { ui_state, .. } = body
        {
            ui_state.clone_from(&kept);
        }
    }
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        hub.apply_events(index_events(index, true, 0, rows), cx);
        hub.apply_events(workspace, cx);
    });
    cx.run_until_parked();
    serve_chats(cx);
}

/// The picture's own layer would be drawn over what the main area fades in
/// from.
#[gpui::test]
fn an_open_pane_comes_back_with_the_app_and_shows_once_uncovered(cx: &mut TestAppContext) {
    let (shell, cx) = super::super::sidebar_view::tests::mount_launching(cx);
    // Long enough for the logo, after which the content fades in.
    let ago = std::time::Duration::from_secs(5);
    shell.update(cx, |s, _| s.age_launch_for_test(ago));
    let mut opened = super::Opened::default();
    opened.set(&repo(), true);
    chat_in(opened.patch(None), cx);
    serve(all(vec![row(DevicePhase::Off {})]), cx);
    assert!(is_shown(&shell, cx) && asked(cx).is_none());
    let covered = |cx: &mut VisualTestContext| {
        let covered = shell.read_with(cx, |s, cx| s.devices.panes[&repo()].read(cx).covered);
        // The cover can end between the two, and the next frame tells.
        assert!(covered || cx.debug_bounds("launch-cover").is_none());
        covered
    };
    assert!(covered(cx));
    wait("the content", cx, |cx| {
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        !covered(cx)
    });
    assert!(is_shown(&shell, cx));
}

/// One that an agent had started once the app ran.
fn by_agent(phase: DevicePhase, since_ms: i64) -> DeviceRow {
    let session = "01JEB6Q9X1Y2Z3A4B5C6D7E8G0".parse().ok();
    DeviceRow {
        lease: Some(DeviceLease {
            since_ms: LATER + since_ms,
            session,
            profile: None,
        }),
        ..row(phase)
    }
}

const LATER: i64 = 1 << 50;

fn queued() -> DevicePhase {
    let wait = DeviceWait::Slot {};
    DevicePhase::Queued { position: 1, wait }
}

/// Whether the worktree is marked, as the button's dot shows.
fn dot(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
    shell.read_with(cx, |s, cx| s.device_marks(cx).contains_key(&repo()))
}

#[gpui::test]
fn an_agent_s_device_shows_as_it_starts_and_leaves_the_keyboard(cx: &mut TestAppContext) {
    let (shell, cx) = chatting(cx);
    serve(all(Vec::new()), cx);
    let chat = shell.read_with(cx, |s, _| s.selected_chat().cloned().unwrap());
    let composer = chat.read_with(cx, |c, cx| c.composer_focus(cx).unwrap());
    cx.update(|window, cx| window.focus(&composer, cx));
    cx.run_until_parked();
    cx.simulate_input("half a ");
    serve(all(vec![by_agent(queued(), 0)]), cx);
    assert!(is_shown(&shell, cx));
    assert!(matches!(phase(&shell, cx), Phase::Coming(_)));
    assert!(cx.update(|window, _| composer.is_focused(window)));
    cx.simulate_input("message");
    assert!(cx.update(|window, _| composer.is_focused(window)));
    let text = chat.read_with(cx, |c, cx| c.composer_editor().read(cx).text().to_owned());
    assert_eq!(text, "half a message");
    assert!(asked(cx).is_none());
}

#[gpui::test]
fn an_agent_s_device_waits_for_a_chat_of_its_worktree(cx: &mut TestAppContext) {
    let (shell, cx) = chatting(cx);
    serve(all(Vec::new()), cx);
    let elsewhere = DeviceRow {
        worktree: other("/login", queued()).worktree,
        ..by_agent(queued(), 0)
    };
    serve(all(vec![elsewhere]), cx);
    assert!(!is_shown(&shell, cx));
    // Another chat is in view.
    navigate(&shell, cx, 1);
    serve(all(vec![by_agent(queued(), 0)]), cx);
    assert!(!is_shown(&shell, cx));
    shell.update(cx, |s, cx| s.leave_loose(cx));
    cx.run_until_parked();
    assert!(is_shown(&shell, cx));
}

#[gpui::test]
fn a_pane_the_user_closed_stays_closed_while_the_worktree_has_the_device(cx: &mut TestAppContext) {
    let (shell, cx) = chatting(cx);
    // One the user took from a terminal opens once an agent uses it.
    let used = |since_ms, by: bool| {
        let mut row = DeviceRow {
            run: unavailable().run,
            ..by_agent(DevicePhase::Ready {}, since_ms)
        };
        row.lease.as_mut().unwrap().session = None;
        let session = "01JEB6Q9X1Y2Z3A4B5C6D7E8G0".to_owned();
        row.run.as_mut().unwrap().control =
            by.then_some(chasm_protocol::DeviceControl::Agent { session });
        all(vec![row])
    };
    serve(used(0, false), cx);
    assert!(!is_shown(&shell, cx) && dot(&shell, cx));
    serve(used(0, true), cx);
    assert!(is_shown(&shell, cx));

    run(&shell, Cmd::ToggleDevice, cx);
    for by in [false, true] {
        serve(used(0, by), cx);
        assert!(!is_shown(&shell, cx) && dot(&shell, cx));
    }
    navigate(&shell, cx, 1);
    shell.update(cx, |s, cx| s.leave_loose(cx));
    cx.run_until_parked();
    assert!(!is_shown(&shell, cx));
    // Given up and taken again, it is another time.
    serve(all(vec![row(DevicePhase::Off {})]), cx);
    serve(all(vec![by_agent(queued(), 9)]), cx);
    assert!(is_shown(&shell, cx));
}

#[gpui::test]
fn a_device_from_before_the_app_started_opens_no_pane(cx: &mut TestAppContext) {
    let (shell, cx) = chatting(cx);
    let mut before = by_agent(DevicePhase::Ready {}, 0);
    before.run = unavailable().run;
    before.lease.as_mut().unwrap().since_ms = 1;
    serve(all(vec![before]), cx);
    assert!(!is_shown(&shell, cx) && dot(&shell, cx));
}

#[gpui::test]
fn what_the_user_has_beside_the_chat_stays_there(cx: &mut TestAppContext) {
    let (shell, cx) = chatting(cx);
    serve(all(Vec::new()), cx);
    let chat = shell.read_with(cx, |s, _| s.chat_beside_device().unwrap());
    let toggle = |cx: &mut VisualTestContext| {
        shell.update_in(cx, |s, window, cx| s.open_browser(chat, window, cx));
        cx.run_until_parked();
    };
    let opens = |since_ms, cx: &mut VisualTestContext| {
        serve(all(vec![by_agent(queued(), since_ms)]), cx);
        is_shown(&shell, cx)
    };
    // Windows has no web previews.
    if !cfg!(windows) {
        toggle(cx);
        assert!(!opens(1, cx));
        shell.read_with(cx, |s, cx| assert!(s.browser_open(chat, cx)));
        // Closing it asks for no other pane.
        toggle(cx);
        assert!(!is_shown(&shell, cx) && dot(&shell, cx));
        toggle(cx);
        run(&shell, Cmd::MaximiseBrowser, cx);
        assert!(!opens(2, cx));
        assert!(shell.read_with(cx, |s, _| s.beside_maximised()));
        run(&shell, Cmd::MaximiseBrowser, cx);
        toggle(cx);
    }

    shell.update_in(cx, |s, window, cx| s.toggle_changes(window, cx));
    cx.run_until_parked();
    assert!(!opens(3, cx));
    assert!(shell.read_with(cx, |s, _| s.shown_changes().is_some()));
    shell.update(cx, |s, cx| s.close_changes(cx));
    cx.run_until_parked();
    assert!(!is_shown(&shell, cx));

    let whole = cx.update(|window, _| window.viewport_size());
    cx.simulate_resize(gpui::size(gpui::px(780.), gpui::px(600.)));
    cx.run_until_parked();
    assert!(!opens(4, cx) && dot(&shell, cx));
    cx.simulate_resize(whole);
    cx.run_until_parked();
    assert!(!is_shown(&shell, cx));
    assert!(opens(5, cx));
}

#[gpui::test]
fn without_xcode_or_a_system_the_way_on_is_told(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, Start::Placed);
    let mut told = all(vec![row(DevicePhase::Off {})]);
    told.problem = Some(DeviceProblem {
        message: "Chasm needs Xcode for its devices".into(),
        hint: "Install Xcode and open it once, then try again".into(),
        detail: "xcrun: error: unable to find utility \"simctl\"".into(),
        ..DeviceProblem::default()
    });
    let held = card(&told);
    assert_eq!(held.offers, [Offer::Retry]);
    assert!(!held.hint.unwrap().contains("xcrun"));
    assert!(held.detail.unwrap().contains("simctl"));

    // chasmd hasn't looked, then has and found nothing.
    let mut none = all(Vec::new());
    (none.bases, none.installed) = (Vec::new(), Vec::new());
    for (looked, says) in [
        (false, "Looking for"),
        (true, "No iOS Simulator is installed"),
    ] {
        none.looked = looked;
        serve(none.clone(), cx);
        let (kinds, empty) = shell.read_with(cx, |s, cx| s.device_kinds(cx));
        assert!(kinds.is_empty() && empty.starts_with(says), "{empty}");
    }
}

#[gpui::test]
fn looking_back_opens_a_pane_that_is_hidden(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, Start::Placed);
    let blocked = |cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, cx| s.device_past_blocked(cx).is_some())
    };
    // Without a device there never was anything.
    serve(all(Vec::new()), cx);
    assert!(blocked(cx));
    serve(all(vec![unavailable()]), cx);
    assert!(!is_shown(&shell, cx) && !blocked(cx));
    run(&shell, Cmd::LookBackDevice, cx);
    assert!(is_shown(&shell, cx));
}

#[test]
fn what_cannot_be_shown_says_what_helps_and_keeps_the_cause_for_a_tooltip() {
    let unseen = card(&all(vec![unavailable()]));
    assert!(!unseen.hint.unwrap().contains("build"));
    assert_eq!(unseen.offers, [Offer::Reopen]);
    assert_eq!(unseen.detail.unwrap(), "This build can't drive simulators");
}
