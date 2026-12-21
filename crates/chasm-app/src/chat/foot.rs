//! How the composer's foot fits a narrow pane. Its pills give up text in
//! a set order, each step with those before it, until the row holds
//! them: first the notes on what the next turn takes, then a speed pill
//! that says only "Standard", then the effort's and the mode's labels,
//! each for a short one, then the effort pill with any other speed pill,
//! and the mode pill (⇧⇥ still steps through the modes), unless it
//! bypasses permissions, which always shows. Past the last step the model's name
//! is cut short; its mark and chevron stay.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{App, Bounds, EntityId, FontWeight, IntoElement, Pixels, Window, canvas, prelude::*};

use super::ChatView;
use crate::style;

/// What the foot's pills give up, in order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Squeeze {
    /// Everything shows.
    #[default]
    None,
    /// The "→ … from the next turn" notes go.
    Notes,
    /// A speed pill that says only "Standard" goes.
    Standard,
    /// The effort pill says "High", not "High effort".
    Effort,
    /// The mode pill says "Plan", not "Plan mode".
    Mode,
    /// The effort pill goes, and any speed pill.
    NoEffort,
    /// The mode pill goes.
    NoMode,
}

const STEPS: [Squeeze; 6] = [
    Squeeze::Notes,
    Squeeze::Standard,
    Squeeze::Effort,
    Squeeze::Mode,
    Squeeze::NoEffort,
    Squeeze::NoMode,
];

/// A pill's text: its label, the shorter one it gives way to, and the
/// note on what the next turn takes, if any.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct PillText {
    pub label: String,
    pub short: String,
    pub note: Option<String>,
}

/// A setting pill's chevron, and its gap, in design px.
const SETTING_CHEVRON: f32 = 5. + 10.;
/// The pills' sides, chevron and gap, in design px.
const SETTING_CHROME: f32 = 6. + 6. + SETTING_CHEVRON;
/// The model pill's sides, less its negative margin, mark and gap.
const MODEL_CHROME: f32 = 6. + 6. - 6. + 14. + 5.;
/// The model pill's chevron, and its gap, when it opens a menu.
const MODEL_MENU: f32 = 5. + 10.;
/// The narrowest the model pill gets, its name cut away: its mark and,
/// with a menu, its chevron.
pub(super) fn model_min(menu: bool) -> f32 {
    MODEL_CHROME + if menu { MODEL_MENU } else { 0. }
}

/// Between a pill and its note, and between pills.
const NOTE_GAP: f32 = 6.;
const PILL_GAP: f32 = 4.;

/// The least squeeze that fits pills `need` design px wide in `room`,
/// `savings` being what each step gives back, in order. The last step
/// when none fits: what is left, the model's name gives up.
pub(super) fn squeeze(room: f32, need: f32, savings: [f32; 6]) -> Squeeze {
    if need <= room {
        return Squeeze::None;
    }
    let mut need = need;
    for (step, saving) in STEPS.into_iter().zip(savings) {
        need -= saving;
        if need <= room {
            return step;
        }
    }
    Squeeze::NoMode
}

impl PillText {
    /// Its label as `squeeze` leaves it, for the pill of `step`.
    pub fn shown(&self, squeeze: Squeeze, step: Squeeze) -> &str {
        if squeeze >= step {
            &self.short
        } else {
            &self.label
        }
    }

    /// Its note, unless `squeeze` drops notes.
    pub fn note(&self, squeeze: Squeeze) -> Option<&str> {
        self.note.as_deref().filter(|_| squeeze < Squeeze::Notes)
    }
}

/// The foot row's room for its pills, in design px, as last laid out.
#[derive(Clone, Default)]
pub(super) struct Room(Rc<Cell<Option<f32>>>);

impl Room {
    /// Records the row's room as it is laid out, drawing `view` again
    /// when it changed.
    pub fn track(&self, view: EntityId) -> impl IntoElement {
        let room = self.0.clone();
        canvas(
            move |bounds: Bounds<Pixels>, window: &mut Window, _: &mut App| {
                let zoom = window.rem_size() / chasm_ui::tokens::REM;
                let width = f32::from(bounds.size.width) / zoom;
                if room.replace(Some(width)) != Some(width) {
                    window.on_next_frame(move |_, cx| cx.notify(view));
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }
}

impl ChatView {
    /// How much the foot's pills give up to fit the room they had last
    /// frame; nothing before the foot is laid out.
    pub(super) fn foot_squeeze(&self, window: &Window, cx: &App) -> Squeeze {
        let Some(room) = self.foot_room.0.get() else {
            return Squeeze::None;
        };
        let width = |text: &str, size| {
            crate::sidebar::text_width(window, text, size, FontWeight::NORMAL).ceil()
        };
        let mut need = 0.;
        let mut pills: usize = 0;
        let mut savings = [0.; 6];
        let mut note = |note: Option<&str>, need: &mut f32| {
            if let Some(note) = note {
                let w = NOTE_GAP + width(note, style::ty::CAPTION);
                *need += w;
                savings[0] += w;
            }
        };
        if let Some((view, menu)) = self.model_view(cx) {
            pills += 1;
            let name = match self.model_listing(cx) {
                true => super::meta::LISTING_MODEL,
                false => view.now.as_deref().unwrap_or(super::meta::DEFAULT_MODEL),
            };
            need += MODEL_CHROME + width(name, style::ty::LABEL);
            if menu {
                need += MODEL_MENU;
            }
        }
        // An effort pill without efforts to choose, before the agent lists
        // them, has neither bars nor a chevron.
        let effort_chrome = match self.efforts(cx) {
            Some(e) => SETTING_CHROME + super::settings::effort_bars_width(e.len()),
            None => SETTING_CHROME - SETTING_CHEVRON,
        };
        // Each with the step that shortens it and the one that hides it.
        let settings = [
            (2, Some(4), self.effort_text(cx), effort_chrome),
            (
                3,
                (!self.bypasses(cx)).then_some(5),
                self.mode_text(cx),
                SETTING_CHROME,
            ),
        ];
        let mut shorter = [0.; 6];
        for (step, hide, text, chrome) in settings {
            let Some(text) = text else { continue };
            pills += 1;
            let label = width(&text.label, style::ty::LABEL);
            let short = width(&text.short, style::ty::LABEL);
            need += chrome + label;
            shorter[step] = label - short;
            if let Some(hide) = hide {
                shorter[hide] = PILL_GAP + chrome + short;
            }
            note(text.note.as_deref(), &mut need);
        }
        if let Some((label, standard)) = self.speed_label(cx) {
            pills += 1;
            let speed = SETTING_CHROME + width(&label, style::ty::LABEL);
            need += speed;
            savings[if standard { 1 } else { 4 }] += speed + PILL_GAP;
        }
        for (saving, more) in savings.iter_mut().zip(shorter) {
            *saving += more;
        }
        need += PILL_GAP * pills.saturating_sub(1) as f32;
        squeeze(room, need, savings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn waiting_for_a_snapshot_keeps_the_empty_composers_width(cx: &mut gpui::TestAppContext) {
        use super::super::tests::{asked, live, session};
        use chasm_protocol::Topic;

        let (chat, cx) = asked(cx, live(1, ""));
        let (hub, room) = chat.read_with(cx, |chat, _| (chat.hub.clone(), chat.foot_room.clone()));
        let width = room.0.get().expect("composer laid out");
        let _lease = hub.update(cx, |hub, cx| {
            assert!(hub.state().can_act());
            let lease = hub.acquire(
                Topic::Live {
                    session: session(4),
                },
                cx,
            );
            assert!(hub.state().connected());
            assert!(!hub.state().can_act());
            lease
        });
        cx.run_until_parked();
        assert_eq!(room.0.get(), Some(width));
    }

    /// The widest room, narrowing, at which a blank Codex session that
    /// bypasses permissions drops its speed pill, at `tier`, and its
    /// effort pill.
    fn speed_and_effort_gone(cx: &mut gpui::TestAppContext, tier: Option<&str>) -> (u32, u32) {
        use super::super::tests::{asked, facts, live};
        use chasm_model::{ApprovalMode, Harness, ModelOption, SpeedTier};

        let mut snapshot = live(1, "");
        snapshot.speed.tier = tier.map(Into::into);
        snapshot.state.models.push(ModelOption {
            description: None,
            resolved: None,
            id: "astra".into(),
            name: "GPT-6.3-Astra".into(),
            provider: None,
            default: true,
            efforts: ["low", "medium", "high"].map(String::from).into(),
            default_effort: Some("medium".into()),
            speeds: vec![SpeedTier {
                id: "priority".into(),
                name: "Fast".into(),
                description: "2x speed".into(),
            }],
        });
        let (chat, cx) = asked(cx, snapshot);
        chat.update(cx, |chat, _| {
            let mut session = facts(Harness::Codex, "/".into());
            session.approvals = ApprovalMode::Skip;
            session.blank = true;
            chat.facts = Some(session);
        });
        cx.update(|window, cx| {
            let chat = chat.read(cx);
            assert!(chat.bypasses(cx));
            let (_, standard) = chat.speed_label(cx).unwrap();
            let (mut speed, mut effort) = (None, None);
            for room in (0..800).rev() {
                chat.foot_room.0.set(Some(room as f32));
                let squeeze = chat.foot_squeeze(window, cx);
                if squeeze >= Squeeze::NoEffort || (squeeze >= Squeeze::Standard && standard) {
                    speed.get_or_insert(room);
                }
                if squeeze >= Squeeze::NoEffort {
                    effort.get_or_insert(room);
                }
            }
            (speed.unwrap(), effort.unwrap())
        })
    }

    #[gpui::test]
    fn a_standard_speed_gives_way_before_the_effort(cx: &mut gpui::TestAppContext) {
        // "Standard" says nothing a turn doesn't take anyway: it goes
        // first, and the effort shows on in the room it leaves.
        let (speed, effort) = speed_and_effort_gone(cx, None);
        assert!(speed > effort, "speed gone at {speed}, effort at {effort}");
    }

    #[gpui::test]
    fn a_faster_speed_shows_as_long_as_the_effort(cx: &mut gpui::TestAppContext) {
        // It costs more, so it doesn't go unseen while the effort shows.
        let (speed, effort) = speed_and_effort_gone(cx, Some("priority"));
        assert_eq!(speed, effort);
    }

    #[test]
    fn pills_give_up_text_in_order_until_they_fit() {
        // Notes 40, a standard speed pill 25, effort 30, mode 20; hiding
        // the effort pill 60 more, the mode pill 50.
        let savings = [40., 25., 30., 20., 60., 50.];
        let need = 325.;
        assert_eq!(squeeze(325., need, savings), Squeeze::None);
        assert_eq!(squeeze(324., need, savings), Squeeze::Notes);
        assert_eq!(squeeze(285., need, savings), Squeeze::Notes);
        assert_eq!(squeeze(284., need, savings), Squeeze::Standard);
        assert_eq!(squeeze(260., need, savings), Squeeze::Standard);
        assert_eq!(squeeze(259., need, savings), Squeeze::Effort);
        assert_eq!(squeeze(230., need, savings), Squeeze::Effort);
        assert_eq!(squeeze(210., need, savings), Squeeze::Mode);
        assert_eq!(squeeze(209., need, savings), Squeeze::NoEffort);
        assert_eq!(squeeze(150., need, savings), Squeeze::NoEffort);
        assert_eq!(squeeze(149., need, savings), Squeeze::NoMode);
        // Short of room even then, the model's name gives up the rest.
        assert_eq!(squeeze(20., need, savings), Squeeze::NoMode);
        // A step that gives nothing back, as with no note, is passed over.
        let savings = [0., 0., 30., 20., 60., 50.];
        assert_eq!(squeeze(295., need, savings), Squeeze::Effort);
    }
}
