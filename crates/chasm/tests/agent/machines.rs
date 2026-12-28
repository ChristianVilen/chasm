//! `chasm automation` on another machine, through an app the test plays:
//! it knows two real chasmds and carries calls from one to the other.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use chasm_client::{ChannelConnector, Client, Config, Event, Events};
use chasm_core::channel::{Channel, ChannelPaths};
use chasm_model::ActionId;
use chasm_protocol::{
    ActResult, Action, ClientKind, Machine, MachineAnswer, MachineAsk, Row, ServerMsg, Topic,
    TopicSnapshot,
};

use crate::support::{Chasm, text};

const WORKS: u8 = 0;
/// The other machine is away, with its automations as last known.
const AWAY: u8 = 1;
/// The other machine does what it is asked, and the answer is lost.
const LOSES_ANSWERS: u8 = 2;

fn client(chasm: &Chasm, kind: ClientKind) -> (Client, Events) {
    let uid = std::os::unix::fs::MetadataExt::uid(&chasm.home.path().metadata().unwrap());
    let channel = Channel::parse(&chasm.channel).unwrap();
    let paths = ChannelPaths::new(channel, chasm.home.path(), uid);
    let config = Config {
        channel: chasm.channel.clone(),
        kind,
        build_id: chasm_build::BUILD_ID.into(),
        build_seq: chasm_build::BUILD_SEQ,
    };
    let (client, events) = Client::start(config, ChannelConnector::new(paths, false));
    wait(&events, |e| {
        matches!(e, Event::Welcome { .. }).then_some(())
    });
    (client, events)
}

fn wait<T>(events: &Events, mut want: impl FnMut(Event) -> Option<T>) -> T {
    let end = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        assert!(std::time::Instant::now() < end, "nothing came");
        if let Ok(event) = events.recv_timeout(Duration::from_millis(100))
            && let Some(found) = want(event)
        {
            return found;
        }
    }
}

fn rows(client: &Client, events: &Events) -> Vec<Row> {
    let index = client.subscribe(Topic::Index {});
    let rows = wait(events, |e| match e {
        Event::Topic {
            handle,
            msg:
                ServerMsg::Snapshot {
                    body: TopicSnapshot::Index { rows },
                    ..
                },
        } if handle == index => Some(rows),
        _ => None,
    });
    client.unsubscribe(index);
    rows
}

fn acted(client: &Client, events: &Events, id: ActionId, action: Action) -> ActResult {
    client.act_with_id(id, action);
    wait(events, |e| match e {
        Event::Ack { action_id, result } if action_id == id => Some(result),
        _ => None,
    })
}

/// Has an app connect `here`, which knows `there` as "devbox".
fn app(here: &Chasm, there: &Chasm) -> Arc<AtomicU8> {
    let how = Arc::new(AtomicU8::new(WORKS));
    let app = how.clone();
    let (ours, asked) = client(here, ClientKind::App);
    let (theirs, answers) = client(there, ClientKind::Ctl);
    std::thread::spawn(move || {
        while let Some(event) = asked.recv() {
            let Event::MachineCall(call) = event else {
                continue;
            };
            let how = how.load(Ordering::Relaxed);
            let answer = match call.ask {
                MachineAsk::List {} => {
                    let rows = rows(&theirs, &answers);
                    let asking = chasm_protocol::asking(rows.iter());
                    let (mut projects, mut automations) = (Vec::new(), Vec::new());
                    for row in rows {
                        match row {
                            Row::Project(p) => projects.push(p),
                            Row::Automation(a) => automations.push(*a),
                            _ => {}
                        }
                    }
                    let machine = |id: &str, name: &str, here| Machine {
                        id: id.into(),
                        name: name.into(),
                        also: Vec::new(),
                        here,
                        away: None,
                        known_ms: None,
                        projects: Vec::new(),
                        automations: Vec::new(),
                        asking: Default::default(),
                        limited: Default::default(),
                    };
                    let there = Machine {
                        away: (how == AWAY).then(|| "isn't connected".into()),
                        known_ms: (how == AWAY).then_some(1_766_844_720_000),
                        projects,
                        automations,
                        asking,
                        ..machine("srv-1", "devbox", false)
                    };
                    Ok(MachineAnswer::Machines {
                        machines: vec![machine("local", "studio", true), there],
                    })
                }
                MachineAsk::Fetch { what, .. } => {
                    let req = theirs.fetch(what);
                    let body = wait(&answers, |e| match e {
                        Event::Fetched { req: r, body } if r == req => Some(body),
                        _ => None,
                    });
                    Ok(MachineAnswer::Fetched { body })
                }
                MachineAsk::Act { action, .. } => {
                    let result = acted(&theirs, &answers, call.id, action);
                    match how {
                        LOSES_ANSWERS => {
                            Err("the connection to devbox broke before it answered".into())
                        }
                        _ => Ok(MachineAnswer::Acted { result }),
                    }
                }
            };
            ours.machine_reply(call.id, answer);
        }
    });
    app
}

/// `change --on` moves an automation with what else is changed. One whose
/// answer is lost stays, paused. One on another machine is added and changed
/// from here, and left alone while that machine is away.
#[test]
fn an_automation_is_moved_to_another_machine() {
    let here = Chasm::start("move-here", 1);
    let there = Chasm::start("move-there", 1);
    let app = app(&here, &there);
    here.ok(&["automation", "add", "Check", "look", "--every", "1h"]);
    let change = ["automation", "change", "Check", "--on"];
    let stays = here.ok(&[&change[..], &["studio"]].concat());
    assert_eq!(stays, "Check is there already\n");
    let to = [&change[..], &["devbox", "--name", "Checked"]].concat();
    let moved = here.ok(&to);
    for want in ["Moved Checked\n", "Machine:      devbox", "every 1h"] {
        assert!(moved.contains(want), "{want}: {moved}");
    }
    let list = here.ok(&["automation", "list"]);
    assert_eq!(list.lines().count(), 1, "{list}");
    let shown = there.ok(&["automation", "show", "Checked"]);
    assert!(
        shown.contains("  look") && !shown.contains("paused"),
        "{shown}"
    );

    let add = ["automation", "add", "There", "look", "--every", "1h"];
    here.ok(&[&add[..], &["--on", "DEVBOX"]].concat());
    here.ok(&["automation", "change", "There", "--every", "2h"]);
    let shown = there.ok(&["automation", "show", "There"]);
    assert!(shown.contains("every 2h"), "{shown}");
    app.store(AWAY, Ordering::Relaxed);
    let said = text(&here.run(&["automation", "pause", "There"]));
    assert!(said.contains("devbox isn't connected"), "{said}");
    app.store(WORKS, Ordering::Relaxed);

    here.ok(&["automation", "add", "Second", "look", "--every", "1h"]);
    app.store(LOSES_ANSWERS, Ordering::Relaxed);
    let said = text(&here.run(&["automation", "change", "Second", "--on", "devbox"]));
    assert!(
        said.contains("Second is paused, and may be on devbox too"),
        "{said}"
    );
    let list = here.ok(&["automation", "list"]);
    assert_eq!(list.matches("Second").count(), 2, "{list}");
}
