//! What the user is told of automations' runs: each thing once, whether or
//! not an app was connected as it happened.

use std::fs;
use std::time::Duration;

use chasm_protocol::{
    Action, AutomationId, AutomationNotice, AutomationNoticeKind as Kind, ReportKind,
};

use crate::automations::{DAY, Rig};

impl Rig {
    /// Waits until exactly `kinds` are to be told of `id`.
    #[track_caller]
    pub(crate) fn untold(&mut self, id: &AutomationId, kinds: &[Kind]) -> Vec<AutomationNotice> {
        let (index, id) = (self.index, id.clone());
        let of = |rig: &Self| {
            rig.row(&id)
                .map(|row| row.notices)
                .filter(|_| rig.app.store.get(index).is_some())
        };
        let mut last = None;
        for _ in 0..200 {
            self.app.holds_within(Duration::from_millis(50), |_| false);
            last = of(self);
            if let Some(notices) = last.take_if(|n| n.iter().map(|n| n.kind).eq(kinds.to_vec())) {
                return notices;
            }
        }
        panic!("not {kinds:?}: {last:#?}\n{}", self.live.log());
    }

    pub(crate) fn tell(&mut self, id: &AutomationId, notices: &[AutomationNotice]) {
        self.done(Action::MarkAutomationNoticesTold {
            automation: id.clone(),
            notices: notices.iter().map(|n| n.seq).collect(),
        });
    }

    /// The `n`th run of `id`, whose prompt is [`Rig::held`]'s, reports this
    /// and ends.
    fn comes_to(&mut self, id: &AutomationId, n: usize, kind: ReportKind, text: &str) {
        let _ = fs::remove_file(self.dir.join("go"));
        self.sleep(DAY);
        let session = self.going(id, n);
        self.report(session, kind, text);
        self.finish();
        self.ended(id, n);
    }
}

/// A finding is told and a quiet run isn't. None is told again after a
/// restart, and what an app didn't tell yet stays.
#[test]
fn how_a_run_ended_is_told_once() {
    let mut rig = Rig::new();
    let held = rig.held();
    let id = rig.add(&held);
    rig.comes_to(&id, 1, ReportKind::Quiet, "all well");
    rig.untold(&id, &[]);
    rig.comes_to(&id, 2, ReportKind::Attention, "2 crashes");
    let found = rig.untold(&id, &[Kind::Finding]);
    assert!(found[0].run.session.is_some());
    rig.restart(|_| ());
    assert_eq!(rig.untold(&id, &[Kind::Finding]), found);
    rig.tell(&id, &found);
    rig.untold(&id, &[]);
    // Again, as an app does that never heard back.
    rig.tell(&id, &found);
    rig.restart(|_| ());
    rig.untold(&id, &[]);
}

/// A request that nobody answers is told, and one answered before anyone
/// told of it isn't. None of it is an ordinary alert of the chat, nor is the
/// end of the run. The run isn't over while it asks, whatever it said.
#[test]
fn a_run_that_asks_is_told_and_its_chat_alerts_of_nothing() {
    let mut rig = Rig::new();
    let id = rig.add("approval");
    rig.sleep(DAY);
    let asks = rig.untold(&id, &[Kind::Asks]);
    let session = asks[0].run.session.unwrap();
    rig.tell(&id, &asks);
    rig.untold(&id, &[]);
    rig.restart(|_| ());
    rig.untold(&id, &[]);
    // It says that it waits, not that it is still going.
    rig.report(session, ReportKind::Quiet, "asked");
    rig.sleep(DAY);
    let detail = rig.until("a skip", &id, |d| d.runs[0].skipped == 1);
    assert_eq!((detail.runs.len(), &detail.runs[0].outcome), (1, &None));
    rig.untold(&id, &[]);
    assert!(!rig.app.raised.contains(&session));

    let other = rig.add("approval");
    rig.sleep(DAY);
    let asks = rig.untold(&other, &[Kind::Asks]);
    let session = asks[0].run.session.unwrap();
    let request = rig.live.live_state(&session.to_string()).open_requests[0]
        .id
        .clone();
    rig.done(Action::Approve {
        session,
        request,
        mode: None,
        from: None,
        chat: None,
    });
    rig.untold(&other, &[Kind::Failed]);
    assert!(!rig.app.raised.contains(&session));

    // Only the user's reply is a turn like any other.
    rig.say(session, "done");
    rig.app
        .wait("the reply's alert", |app| app.raised.contains(&session));
}
