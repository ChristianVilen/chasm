//! The field a snooze's time is typed in, a level deeper in the menu that
//! offers the snoozes.

use super::*;
use crate::sidebar::menu::{MenuCtx, Pick, TimeLine};
use crate::sidebar::snooze_time::{Unread, parse, words};

/// How long typing rests before a text that is no time is said to be none:
/// until then it may be half a word.
const REST: Duration = Duration::from_millis(700);

/// What is typed in the field.
#[derive(Default)]
pub(super) struct Typed {
    text: String,
    /// When it was typed, which `30m` counts from: the time shown holds
    /// still, and is the one Enter takes.
    at: Option<chrono::DateTime<chrono::Local>>,
    rested: bool,
    /// The time it means had passed once Enter was pressed.
    passed: bool,
    _rest: Option<Task<()>>,
}

impl Typed {
    pub(super) fn typed(&mut self, text: String, cx: &mut Context<Shell>) {
        *self = Self {
            text,
            at: Some(sidebar::local_now()),
            _rest: Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(REST).await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(open) = &mut this.menu {
                        open.time.rested = true;
                        cx.notify();
                    }
                });
            })),
            ..Self::default()
        };
    }

    #[cfg(test)]
    pub(super) fn typed_ago(&mut self, ago: chrono::Duration) {
        self.at = self.at.map(|at| at - ago);
    }

    fn line(&self) -> TimeLine {
        let Some(now) = self.at.filter(|_| !self.text.trim().is_empty()) else {
            return TimeLine::Empty;
        };
        if self.passed {
            return TimeLine::Refused(Unread::Past);
        }
        match parse(&self.text, &now) {
            Ok(at) => TimeLine::Until(at.timestamp_millis(), words(&at, &now)),
            Err(why) if self.rested => TimeLine::Refused(why),
            Err(_) => TimeLine::Typing,
        }
    }
}

impl OpenMenu {
    /// What is typed in its field, if it has one its caller reads.
    pub(super) fn typed(&self) -> &str {
        match self.target {
            MenuTarget::SnoozeTime(_) => &self.time.text,
            _ => self.search.query(),
        }
    }
}

impl Shell {
    /// The field's menu, while what menu `from` snoozes is there.
    pub(super) fn snooze_time_menu(
        &self,
        from: &MenuTarget,
        typed: &Typed,
        ctx: impl Fn(SessionId) -> MenuCtx,
    ) -> Option<Vec<chasm_ui::menu::MenuItem<Pick>>> {
        let line = typed.line();
        match from {
            MenuTarget::Session(id) => {
                let row = self.model.agent(*id).filter(|r| !r.archived())?;
                let back = menu::snooze_heading(row).to_owned();
                let snooze = |op| Pick::Act(*id, op);
                let why = ctx(*id).unavailable();
                Some(menu::time_menu(line, back, why, snooze))
            }
            MenuTarget::Sessions(ids) => {
                let rows = self.live_agents(ids);
                let first = rows.first()?;
                let ready: Vec<SessionId> = (rows.iter().map(|r| r.id))
                    .filter(|id| ctx(*id).unavailable().is_none())
                    .collect();
                let why = (ctx(first.id).unavailable()).filter(|_| ready.is_empty());
                let back = menu::snooze_all_heading(rows.len());
                let snooze = |op| Pick::ActAll(ready, op);
                Some(menu::time_menu(line, back, why, snooze))
            }
            _ => None,
        }
    }

    /// Whether `pick` is a typed time that has passed since it was typed,
    /// which the field then says instead.
    pub(super) fn snooze_time_passed(&mut self, pick: &Pick, cx: &mut Context<Self>) -> bool {
        let (Pick::Act(_, op) | Pick::ActAll(_, op)) = pick else {
            return false;
        };
        let FocusOp::Snooze(chasm_protocol::SnoozeUntil::Deadline { at_ms }) = op else {
            return false;
        };
        let Some(open) = &mut self.menu else {
            return false;
        };
        let field = matches!(open.target, MenuTarget::SnoozeTime(_));
        if !field || *at_ms > sidebar::now_ms() {
            return false;
        }
        open.time.passed = true;
        open.picks = None;
        cx.notify();
        true
    }
}
