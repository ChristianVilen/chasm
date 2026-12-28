//! Calls on the other machines the app knows ([`chasm_protocol::MachineCall`]).

use chasm_protocol::{MachineAnswer, MachineCall};

use super::*;

pub(crate) type Answer = Result<MachineAnswer, String>;

impl Actor {
    pub(super) fn call_machines(&mut self, call: Box<MachineCall>, reply: Sender<Answer>) {
        let id = call.id;
        let app = (self.welcomed.values()).find(|c| c.is_app() && !c.is_closed());
        match app.filter(|app| app.push_global(ServerMsg::MachineCall(call))) {
            Some(app) => {
                self.machine_calls.insert(id, (app.id, reply));
            }
            None => {
                let why = "no Chasm app is connected, and other machines are reached through it";
                let _ = reply.send(Err(why.into()));
            }
        }
    }

    pub(super) fn machines_answered(&mut self, conn: ConnId, id: ActionId, answer: Answer) {
        if (self.machine_calls.get(&id)).is_some_and(|(app, _)| *app == conn)
            && let Some((_, reply)) = self.machine_calls.remove(&id)
        {
            let _ = reply.send(answer);
        }
    }
}
