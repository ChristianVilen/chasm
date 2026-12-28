//! The card of each automation an agent made in the chat, where it made it.
//!
//! `Live` names the automations made in the chat. How each is now comes
//! from the window ([`CardFacts`]), which has the `Index` and carries out
//! what the card's buttons do ([`FromCard`]). Its prompt is in neither, so
//! the card asks chasmd for it, once for each time the automation changed.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use chasm_model::ActionId;
use chasm_protocol::{AutomationCard, FetchBody, FetchReq};
use chasm_ui::tip::Beside as _;
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, Entity, EventEmitter, SharedString, Stateful, Task,
    div, prelude::*,
};

use super::ChatView;
use super::rows::fold_after;
use super::ui::{self, Tone};
use crate::icons::{Icon, icon};
use crate::sidebar::automation_acts::Act;
use crate::style;
use crate::style::Typed as _;
use crate::sync::SyncHub;
use crate::workspace::AutomationKey;

/// Lines of its prompt a card shows before it folds.
const PROMPT_LINES: usize = 4;

/// And characters, of a prompt written as one long paragraph.
const PROMPT_CHARS: usize = 340;

/// How long after a prompt couldn't be told it is asked for again.
const ASK_AGAIN: Duration = Duration::from_secs(5);

/// The width of the column of labels.
const LABEL_W: f32 = 72.;

/// An automation as its card shows it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct CardFacts {
    /// Of the machine it is on, which knows its prompt.
    pub hub: Entity<SyncHub>,
    pub rev: ActionId,
    pub name: String,
    pub runs: String,
    pub machine: String,
    /// The project, and where in it.
    pub place: Vec<String>,
    pub harness: &'static str,
    /// The model, effort and permission mode.
    pub agent: Vec<String>,
    pub next: String,
    /// Its buttons, and why one can't be used.
    pub acts: Vec<(Act, Option<String>)>,
}

/// What the card asks of the window.
pub(crate) enum FromCard {
    /// The chat's automations changed: tell it of them.
    Listed,
    Open(AutomationKey),
    Do(AutomationKey, Act),
}

impl EventEmitter<FromCard> for ChatView {}

#[derive(Default)]
pub(super) struct Cards {
    told: HashMap<AutomationKey, CardFacts>,
    /// The prompt of each, and the change it is from.
    prompts: HashMap<AutomationKey, (ActionId, String)>,
    asking: HashSet<AutomationKey>,
    /// The changes whose prompt chasmd couldn't tell.
    failed: HashMap<AutomationKey, ActionId>,
    unfolded: HashSet<AutomationKey>,
    /// Asks for the failed ones again after a while.
    again: Option<Task<()>>,
}

impl ChatView {
    fn automation_list<'a>(&self, cx: &'a App) -> &'a [AutomationCard] {
        self.live_ref(cx).map_or(&[], |l| l.automations.as_slice())
    }

    /// The automations whose cards the chat shows.
    pub(crate) fn automations_shown(&self, cx: &App) -> Vec<AutomationKey> {
        (self.automation_list(cx).iter())
            .filter(|card| !card.deleted)
            .filter_map(|card| AutomationKey::of(&card.id))
            .collect()
    }

    /// Takes how the chat's automations are now.
    pub(crate) fn tell_automations(
        &mut self,
        told: HashMap<AutomationKey, CardFacts>,
        cx: &mut Context<Self>,
    ) {
        if self.automations.told == told {
            return;
        }
        self.automations.told = told;
        self.automations.failed.clear();
        self.want_automation_prompts(cx);
        self.invalidate(cx);
    }

    fn want_automation_prompts(&mut self, cx: &mut Context<Self>) {
        let cards = &mut self.automations;
        let wanted: Vec<_> = (cards.told.iter())
            .filter(|(id, facts)| {
                cards
                    .prompts
                    .get(id)
                    .is_none_or(|(rev, _)| *rev != facts.rev)
                    && cards.failed.get(id) != Some(&facts.rev)
            })
            .map(|(id, facts)| (*id, facts.rev, facts.hub.clone()))
            .collect();
        for (id, rev, hub) in wanted {
            if !self.automations.asking.insert(id) {
                continue;
            }
            let what = FetchReq::Automation {
                automation: id.id(),
                before: None,
                limit: 1,
            };
            let me = cx.weak_entity();
            hub.update(cx, |hub, _| {
                hub.fetch_then(what, me, move |chat: &mut Self, _, body, cx| {
                    let cards = &mut chat.automations;
                    cards.asking.remove(&id);
                    match body {
                        Ok(FetchBody::Automation { automation }) => {
                            let told = (automation.row.rev, automation.prompt);
                            // Changed again meanwhile, it is asked for again
                            // when the window tells of that.
                            if told.0 != rev {
                                cards.failed.insert(id, rev);
                            }
                            cards.prompts.insert(id, told);
                        }
                        _ => {
                            cards.failed.insert(id, rev);
                            chat.ask_prompts_again(cx);
                        }
                    }
                    chat.want_automation_prompts(cx);
                    chat.invalidate(cx);
                })
            });
        }
    }

    /// Asks for the prompts that couldn't be told once more in a while.
    fn ask_prompts_again(&mut self, cx: &mut Context<Self>) {
        self.automations.again.get_or_insert_with(|| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(ASK_AGAIN).await;
                let _ = this.update(cx, |chat, cx| {
                    chat.automations.again = None;
                    chat.automations.failed.clear();
                    chat.want_automation_prompts(cx);
                });
            })
        });
    }

    /// When each card's automation was made, its key, and what the card
    /// draws from, which its row's version follows.
    pub(super) fn automation_cards(
        &self,
        cx: &App,
    ) -> Vec<(i64, AutomationKey, impl std::hash::Hash + use<>)> {
        let cards = &self.automations;
        (self.automation_list(cx).iter())
            .filter_map(|card| {
                let id = AutomationKey::of(&card.id)?;
                let prompt = cards.prompts.get(&id).map(|(rev, _)| *rev);
                let drawn = (
                    card.deleted,
                    cards.told.get(&id).cloned(),
                    prompt,
                    cards.failed.contains_key(&id),
                    cards.unfolded.contains(&id),
                );
                Some((card.made_ms, id, drawn))
            })
            .collect()
    }

    pub(super) fn automation_card(
        &mut self,
        id: AutomationKey,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(card) = (self.automation_list(cx).iter())
            .find(|card| AutomationKey::of(&card.id) == Some(id))
            .cloned()
        else {
            return div().into_any_element();
        };
        let facts = (self.automations.told.get(&id).cloned()).filter(|_| !card.deleted);
        let Some(facts) = facts else {
            let word = if card.deleted {
                "Deleted"
            } else {
                "Loading…"
            };
            let head = ui::card_head(Icon::Automation, style::muted())
                .child(ui::card_title().text_color(style::muted()).child(card.name))
                .child(
                    div()
                        .flex_none()
                        .ty_beside(style::ty::CAPTION, style::ty::BODY, cx)
                        .text_color(style::faint())
                        .child(word),
                );
            let gone = ui::card(style::muted())
                .debug_selector(|| "automation-card".into())
                .child(head);
            return gone.into_any_element();
        };
        let title = target("title", id)
            .cursor_pointer()
            .hover(|s| s.text_color(style::accent()))
            .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| cx.emit(FromCard::Open(id))))
            .child(facts.name.clone());
        let head = ui::card_head(Icon::Automation, style::accent())
            .child(ui::card_title().flex().child(title));
        let rows = div()
            .flex()
            .flex_col()
            .gap(style::space::S6)
            .child(fact("Runs", facts.runs, &[]))
            .child(fact("On", facts.machine, &facts.place))
            .child(fact("Agent", facts.harness, &facts.agent))
            .child(fact("Next run", facts.next, &[]));
        let body = div()
            .flex()
            .flex_col()
            .gap(style::space::S10)
            .px(style::space::S14)
            .pb(style::space::S14)
            .ty(style::ty::LABEL)
            .child(rows)
            .child(self.automation_card_prompt(id, ix, cx));
        let buttons = (facts.acts.into_iter()).map(|(act, why)| {
            let selector = match act {
                Act::Edit => named("edit", id),
                Act::RunNow => named("run-now", id),
                Act::Pause | Act::Resume => named("pause", id),
                Act::Delete => named("delete", id),
            };
            let shown = selector.clone();
            ui::button(selector.clone(), "", Tone::Secondary, why.is_none())
                .debug_selector(move || shown.to_string())
                .relative()
                .children(crate::dev_control::maybe_target(|| selector.to_string()))
                .child(icon(act.icon(), style::icon::I11).text_color(style::muted()))
                .child(act.label())
                .map(|b| match why {
                    None => b.on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                        cx.emit(FromCard::Do(id, act));
                    })),
                    Some(why) => {
                        b.tooltip_beside(move |_, cx| crate::tooltip::text(why.clone(), cx))
                    }
                })
        });
        let foot = ui::card_foot(true)
            .child(div().flex_1())
            .children(buttons.collect::<Vec<_>>());
        let card = ui::card(style::accent())
            .debug_selector(|| "automation-card".into())
            .child(head)
            .child(body)
            .child(foot);
        card.into_any_element()
    }

    /// The prompt on its card, folded unless it is short or was unfolded.
    fn automation_card_prompt(
        &mut self,
        id: AutomationKey,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        let block = div()
            .px(style::space::S10)
            .py(style::space::S8)
            .rounded(style::radius::R6)
            .bg(style::panel2());
        let Some((_, prompt)) = self.automations.prompts.get(&id) else {
            let word = match self.automations.failed.contains_key(&id) {
                true => "Couldn't load its prompt",
                false => "Loading its prompt…",
            };
            return block.text_color(style::faint()).child(word);
        };
        let prompt = prompt.trim_end();
        let lines = prompt.lines().count();
        let open = self.automations.unfolded.contains(&id);
        let folded = folded(prompt);
        let long = folded.is_some();
        let shown = folded
            .filter(|_| !open)
            .unwrap_or_else(|| prompt.to_owned());
        block
            .debug_selector(|| "automation-card-prompt".into())
            .child(self.prompt_doc(ix, &super::model::RowKey::Automation(id), &shown, cx))
            .children(long.then(|| {
                target("more", id)
                    .mt(style::space::S4)
                    .text_color(style::accent())
                    .cursor_pointer()
                    .on_click(cx.listener(move |chat, _: &ClickEvent, _, cx| {
                        if !chat.automations.unfolded.remove(&id) {
                            chat.automations.unfolded.insert(id);
                        }
                        chat.invalidate(cx);
                    }))
                    .child(match (open, lines > PROMPT_LINES) {
                        (true, _) => "Show less".to_owned(),
                        (false, true) => format!("Show more · {lines} lines"),
                        (false, false) => "Show more".to_owned(),
                    })
            }))
    }
}

/// The name of a `part` of the card of `id`: a chat can have several.
fn named(part: &str, id: AutomationKey) -> SharedString {
    format!("automation-card-{part}-{}", id.id().0).into()
}

fn target(part: &str, id: AutomationKey) -> Stateful<Div> {
    let name = named(part, id);
    let shown = name.clone();
    (div().id(name.clone()))
        .debug_selector(move || shown.to_string())
        .relative()
        .children(crate::dev_control::maybe_target(|| name.to_string()))
}

/// The start of a prompt too long for the card.
fn folded(prompt: &str) -> Option<String> {
    let lines = fold_after(prompt, PROMPT_LINES);
    let shown = lines.as_deref().unwrap_or(prompt);
    let Some((end, _)) = shown.char_indices().nth(PROMPT_CHARS) else {
        return lines;
    };
    let words = shown[..end].rsplit_once(char::is_whitespace);
    let start = words.map_or(&shown[..end], |(start, _)| start);
    Some(format!("{}…", start.trim_end_matches(['.', ' '])))
}

/// A row of the card: `value`, and what says more of it.
fn fact(label: &'static str, value: impl Into<SharedString>, more: &[String]) -> Div {
    let more: String = more.iter().map(|part| format!(" · {part}")).collect();
    div()
        .flex()
        .items_start()
        .child(
            div()
                .flex_none()
                .w(style::r(LABEL_W))
                .text_color(style::faint())
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_wrap()
                .text_color(style::muted())
                .child(div().text_color(style::text()).child(value.into()))
                .child(div().min_w_0().child(SharedString::from(more))),
        )
}
