//! Has machines do what commands on others ask ([`MachineCall`]), and moves
//! automations. It is the registry's, not a window's: it works with no window
//! open and is done once with several.

use std::collections::HashMap;

use chasm_model::ActionId;
use chasm_protocol::{
    ActResult, Action, AutomationId, AutomationRow, Created, MachineAnswer, MachineAsk,
    MachineCall, NewAutomation,
};
use gpui::Context;

use super::{HostId, HostRegistry, known};
use crate::actions::draft::describe;

/// The actions on their way to a machine.
pub(super) type AllAsked = HashMap<ActionId, Asked>;

pub(super) struct Asked {
    of: HostId,
    done: Done,
}

/// Takes what came of an action, or why that isn't known.
type Done =
    Box<dyn FnOnce(&mut HostRegistry, Result<ActResult, String>, &mut Context<HostRegistry>)>;

const UNKNOWN: &str = "the app doesn't know that machine any more";

/// The automation that `answer` tells of, or why there is none.
fn row(answer: Result<ActResult, String>) -> Result<Box<AutomationRow>, String> {
    match answer? {
        ActResult::Done {
            created: Some(Created::Automation { automation }),
            ..
        } => Ok(automation),
        ActResult::Done { .. } => Err("the machine answered with something else".into()),
        ActResult::Rejected { reason } => Err(describe(&reason)),
    }
}

impl HostRegistry {
    /// Has the machine that `call` names answer it to `from`.
    pub(super) fn relay(&mut self, from: &HostId, call: &MachineCall, cx: &mut Context<Self>) {
        let (id, asker) = (call.id, from.clone());
        let answer = move |this: &mut Self, answer, cx: &mut Context<Self>| {
            if let Some(from) = this.get(&asker) {
                (from.hub()).update(cx, |hub, _| hub.machine_reply(id, answer));
            }
        };
        if !call.ask.is_passed_on() {
            let why = "the app passes on nothing but automations' commands";
            return answer(self, Err(why.into()), cx);
        }
        match call.ask.clone() {
            MachineAsk::List {} => {
                let machines = self.machines(from, cx);
                answer(self, Ok(MachineAnswer::Machines { machines }), cx);
            }
            MachineAsk::Fetch { machine, what } => {
                let host = self.host_of_store(&machine, cx);
                let Some(entry) = host.and_then(|host| self.entry(&host)) else {
                    return answer(self, Err(UNKNOWN.into()), cx);
                };
                let this = cx.weak_entity();
                entry.hub().clone().update(cx, |hub, _| {
                    hub.fetch_then(what, this, move |this, _, body, cx| {
                        answer(this, Ok(MachineAnswer::Fetched { body }), cx)
                    });
                });
            }
            MachineAsk::Act { machine, action } => {
                let Some(host) = self.host_of_store(&machine, cx) else {
                    return answer(self, Err(UNKNOWN.into()), cx);
                };
                let done = move |this: &mut Self, result: Result<_, _>, cx: &mut Context<Self>| {
                    answer(
                        this,
                        result.map(|result| MachineAnswer::Acted { result }),
                        cx,
                    )
                };
                self.have(&host, id, action, done, cx);
            }
        }
    }

    /// The machine with the store ID `store`, if the app has just one: a
    /// copied store makes two.
    fn host_of_store(&self, store: &str, cx: &gpui::App) -> Option<HostId> {
        let mut found = self.host_ids().into_iter().filter(|host| {
            self.entry(host)
                .is_some_and(|entry| known::store_of(entry, cx) == Some(store))
        });
        let host = found.next()?;
        found.next().is_none().then_some(host)
    }

    /// Has `host` do `action` under `id`, and calls `done` once.
    fn have(
        &mut self,
        host: &HostId,
        id: ActionId,
        action: Action,
        done: impl FnOnce(&mut Self, Result<ActResult, String>, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.entry(host) else {
            return done(self, Err(UNKNOWN.into()), cx);
        };
        if let Some(why) = known::away(entry, cx) {
            let why = format!("{} {why}", entry.display_name());
            return done(self, Err(why), cx);
        }
        let hub = entry.hub().clone();
        let asked = Asked {
            of: host.clone(),
            done: Box::new(done),
        };
        self.asked.insert(id, asked);
        let this = cx.weak_entity();
        hub.update(cx, |hub, _| {
            hub.on_acked(id, this, |this, id, result, cx| {
                if let Some(asked) = this.asked.remove(&id) {
                    (asked.done)(this, Ok(result), cx);
                }
            });
            hub.act_with_id(id, action);
        });
    }

    /// The connection to `host` ended, or it is forgotten: what it was asked
    /// has no answer, and no reconnect sends it again, maybe hours later.
    pub(super) fn asked_lost(&mut self, host: &HostId, cx: &mut Context<Self>) {
        let lost: Vec<_> = self.asked.extract_if(|_, a| a.of == *host).collect();
        let name = self.host_display_name(host).to_owned();
        for (id, asked) in lost {
            if let Some(hub) = self.get(host).map(|host| host.hub().clone()) {
                hub.update(cx, |hub, _| hub.discard(id));
            }
            let why = format!("the connection to {name} broke before it answered");
            (asked.done)(self, Err(why), cx);
        }
    }

    /// Moves automation `id`: pauses it on `from`, adds it on `to` with
    /// `settings` and only then deletes it, so that it never runs on both and
    /// is never lost. `done` gets it as it is there, or what went wrong.
    pub fn move_automation(
        &mut self,
        id: AutomationId,
        (from, to): (HostId, HostId),
        settings: Box<NewAutomation>,
        done: impl FnOnce(Result<Box<AutomationRow>, String>, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let new_id = chasm_client::new_action_id;
        let pause = |paused| Action::PauseAutomation {
            automation: id.clone(),
            paused,
        };
        let (stop, go_on) = (pause(true), (!settings.paused).then(|| pause(false)));
        let delete = Action::DeleteAutomation { automation: id };
        let broke_off = format!(
            "It is paused, and may be on {} too",
            self.host_display_name(&to)
        );
        let source = from.clone();
        // Nothing is on `to`, so it goes on where it is.
        let stays = move |this: &mut Self, from: &HostId, why: &str, cx: &mut Context<Self>| {
            if let Some(go_on) = go_on {
                this.have(from, new_id(), go_on, |_, _, _| {}, cx);
            }
            Err(format!("Not moved: {why}."))
        };
        let paused = move |this: &mut Self, answer, cx: &mut Context<Self>| {
            let held = match row(answer) {
                Ok(row) => row.stays_while(),
                Err(why) => return done(Err(format!("Not moved: {why}.")), cx),
            };
            if let Some(why) = held {
                let kept = stays(this, &from, why, cx);
                return done(kept, cx);
            }
            let added = move |this: &mut Self, answer, cx: &mut Context<Self>| {
                let refused = matches!(answer, Ok(ActResult::Rejected { .. }));
                let there = match row(answer) {
                    Ok(row) => row,
                    Err(why) if refused => {
                        let kept = stays(this, &from, &why, cx);
                        return done(kept, cx);
                    }
                    Err(why) => return done(Err(format!("{broke_off}: {why}.")), cx),
                };
                let deleted = move |_: &mut Self, answer, cx: &mut Context<Self>| {
                    done(
                        match answer {
                            Ok(ActResult::Done { .. }) => Ok(there),
                            Ok(ActResult::Rejected { reason }) => Err(describe(&reason)),
                            Err(why) => Err(why),
                        }
                        .map_err(|why| format!("{broke_off}: {why}.")),
                        cx,
                    )
                };
                this.have(&from, new_id(), delete, deleted, cx);
            };
            let add = Action::AddAutomation {
                automation: settings,
            };
            this.have(&to, new_id(), add, added, cx);
        };
        self.have(&source, new_id(), stop, paused, cx);
    }
}

#[cfg(test)]
mod tests {
    use chasm_client::{ConnState, Event};
    use chasm_protocol::{DaemonPhase, InstanceId, Row, ServerMsg, SubId, Topic, TopicSnapshot};
    use gpui::{Entity, TestAppContext};

    use super::super::{ServerId, ServerRecord};
    use super::*;

    fn apply(
        reg: &Entity<HostRegistry>,
        host: &HostId,
        cx: &mut TestAppContext,
        events: impl FnOnce(&crate::sync::SyncHub) -> Vec<Event>,
    ) {
        let hub = reg.read_with(cx, |r, _| r.get(host).unwrap().hub().clone());
        hub.update(cx, |hub, cx| {
            let events = events(hub);
            hub.apply_events(events, cx)
        });
        cx.run_until_parked_with_frame();
    }

    fn connect(reg: &Entity<HostRegistry>, host: &HostId, rows: Vec<Row>, cx: &mut TestAppContext) {
        apply(reg, host, cx, |hub| {
            let handle = hub.handle(&Topic::Index {}).unwrap();
            // Never one served before: a client ignores those.
            let sub = SubId(1 + hub.state().connection() as u32);
            vec![
                Event::State(ConnState::Negotiating),
                Event::Welcome {
                    instance: InstanceId(chasm_client::new_action_id().0),
                    build_id: chasm_build::BUILD_ID.into(),
                    build_seq: chasm_build::BUILD_SEQ,
                    projection_epoch: 1,
                    phase: DaemonPhase::Ready {},
                    store_id: match host.is_local() {
                        true => "store-mac".into(),
                        false => "store-dev".into(),
                    },
                },
                Event::State(ConnState::Synchronizing),
                Event::Resubscribed { handle, sub },
                Event::Topic {
                    handle,
                    msg: ServerMsg::Snapshot {
                        sub,
                        seq: 0,
                        body: TopicSnapshot::Index { rows },
                    },
                },
                Event::State(ConnState::Ready),
                Event::DaemonReady,
            ]
        });
    }

    /// What a command on this machine hears that has `machine` pause one.
    fn pause(
        reg: &Entity<HostRegistry>,
        machine: &str,
        cx: &mut TestAppContext,
        then: impl FnOnce(ActionId, &mut TestAppContext),
    ) -> Vec<(ActionId, Result<MachineAnswer, String>)> {
        let id = chasm_client::new_action_id();
        let ask = MachineAsk::Act {
            machine: machine.into(),
            action: Action::PauseAutomation {
                automation: AutomationId("A".into()),
                paused: true,
            },
        };
        apply(reg, &HostId::Local, cx, |_| {
            vec![Event::MachineCall(Box::new(MachineCall { id, ask }))]
        });
        then(id, cx);
        let hub = reg.read_with(cx, |r, _| r.local().hub().clone());
        hub.update(cx, |hub, _| std::mem::take(&mut hub.machine_replies))
    }

    /// A call reaches the machine with that store and no other, and ends
    /// with its connection: a reconnect mustn't carry it out. What the
    /// machine had stays known meanwhile.
    #[gpui::test]
    fn a_call_reaches_its_machine_and_ends_with_the_connection(cx: &mut TestAppContext) {
        let reg = cx.update(HostRegistry::init_offline);
        let id = ServerId::parse("srv-dev").unwrap();
        let server = HostId::Remote(id.clone());
        let record = ServerRecord::new(id, "devbox", "dev@devbox.lan", "store-dev", "stable");
        reg.update(cx, |r, cx| {
            r.attach_remote_offline(record, cx).unwrap();
            for id in r.host_ids() {
                let hub = r.get(&id).unwrap().hub().clone();
                let index = hub.update(cx, |hub, cx| hub.acquire(Topic::Index {}, cx));
                let entry = match &id {
                    HostId::Local => &mut r.local,
                    HostId::Remote(id) => r.remotes.get_mut(id).unwrap(),
                };
                entry._index = Some(index);
            }
        });
        let rows: Vec<Row> = serde_json::from_value(serde_json::json!([{ "Automation": {
            "id": "01KDFP7Q8R9S0T1V2W3X4Y5Z60", "name": "Check", "project": "p",
            "repeat": { "cron": "0 9 * * *" }, "harness": "Claude", "mode": "Auto",
            "created_ms": 1, "rev": "01KDFP7Q8R9S0T1V2W3X4Y5Z60",
        } }]))
        .unwrap();
        connect(&reg, &HostId::Local, Vec::new(), cx);
        connect(&reg, &server, rows, cx);

        for other in ["local", "srv-dev", "devbox"] {
            let answer = pause(&reg, other, cx, |_, _| {});
            assert!(matches!(&answer[..], [(_, Err(_))]), "{other}: {answer:?}");
        }
        let result = ActResult::Done {
            created: None,
            draft_rev: None,
        };
        let answer = pause(&reg, "store-dev", cx, |action_id, cx| {
            let result = result.clone();
            apply(&reg, &server, cx, |_| {
                vec![Event::Ack { action_id, result }]
            });
        });
        assert!(
            matches!(&answer[..], [(_, Ok(MachineAnswer::Acted { result: r }))] if *r == result),
            "{answer:?}"
        );
        let answer = pause(&reg, "store-dev", cx, |_, cx| {
            apply(&reg, &server, cx, |_| {
                vec![Event::State(ConnState::Disconnected)]
            });
        });
        assert!(
            matches!(&answer[..], [(_, Err(why))] if why.contains("connection to devbox broke")),
            "{answer:?}"
        );
        reg.update(cx, |r, cx| {
            assert!(r.asked.is_empty());
            let machine = r.machines(&HostId::Local, cx).pop().unwrap();
            assert!(machine.away.is_some() && machine.known_ms.is_some());
            assert_eq!(machine.automations[0].name, "Check");
        });
    }
}
