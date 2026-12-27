//! Who gets what is written about a worktree's changes: the chat picked for
//! it, else the one the panel is aimed at, else a new one. The button's
//! menu picks, and sending one comment or all of them goes by the same.

use chasm_model::Harness;
use chasm_ui::menu::{MenuItem, MenuTrigger as _, anchored_menu, menu_panel};
use gpui::{Div, Rgba};
use serde::{Deserialize, Serialize};

use super::*;
use crate::icons::Icon;

/// A menu of more chats than this has a field that filters them.
const FILTERED: usize = 8;

/// Who was picked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SendTo {
    Chat(SessionId),
    New,
}

/// A chat of the worktree, as the menu lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct Chat {
    pub to: Recipient,
    /// Its state's, as in the sidebar.
    pub glyph: (Icon, Rgba),
    /// What it does, or when it last did something.
    pub detail: String,
    /// Another chat started it.
    pub worker: bool,
}

/// Who can be picked in the worktree shown.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Offered {
    /// In the sidebar's order.
    pub chats: Vec<Chat>,
    /// What a new chat there runs, if one can start.
    pub new: Option<Harness>,
}

#[derive(Default)]
pub(super) struct Recipients {
    pub offered: Offered,
    /// Picks hold until what they were made for is sent. One whose chat is
    /// gone counts for nothing.
    picked: HashMap<WorktreeRef, SendTo>,
    /// Who the open menu lists. It keeps its rows as chats come and go, so
    /// none moves from under the pointer or the keys.
    pub menu: Option<Offered>,
}

impl Recipients {
    pub fn close(&mut self) {
        self.menu = None;
    }
}

/// Who gets it, as things are now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Goes {
    Chat(Recipient),
    New(Harness),
}

impl Goes {
    pub fn name(&self) -> &str {
        match self {
            Self::Chat(chat) => &chat.title,
            Self::New(_) => "New chat",
        }
    }

    fn to(&self) -> SendTo {
        match self {
            Self::Chat(chat) => SendTo::Chat(chat.id),
            Self::New(_) => SendTo::New,
        }
    }

    /// What sending `what` to it does, for a tooltip.
    pub fn tip(&self, what: &str) -> String {
        match self {
            Self::Chat(chat) => format!(
                "Send {what} to {}{}",
                chat.title,
                if chat.working {
                    ", queued until it finishes"
                } else {
                    ""
                }
            ),
            Self::New(harness) => format!(
                "Start {} in this worktree and send it {what}",
                crate::harness::short_name(*harness)
            ),
        }
    }
}

impl ChangesView {
    /// Comments are being written, wait or are on their way, so who can get
    /// them matters.
    pub fn has_comments(&self) -> bool {
        !self.pending().is_empty() || self.drafting.is_some() || self.sending.is_some()
    }

    /// Who can get what is written in the worktree shown.
    pub fn set_offered(&mut self, offered: Offered, cx: &mut Context<Self>) {
        if self.recipients.offered != offered {
            self.recipients.offered = offered;
            cx.notify();
        }
    }

    /// Who gets what is sent now.
    pub(super) fn goes(&self) -> Option<Goes> {
        let Offered { chats, new } = &self.recipients.offered;
        let picked = (self.worktree.as_ref()).and_then(|w| self.recipients.picked.get(w));
        let new = new.map(Goes::New);
        let picked = match picked {
            Some(SendTo::Chat(id)) => (chats.iter())
                .find(|c| c.to.id == *id)
                .map(|c| Goes::Chat(c.to.clone())),
            Some(SendTo::New) => new.clone(),
            None => None,
        };
        picked
            .or_else(|| self.recipient.clone().map(Goes::Chat))
            .or(new)
    }

    /// What is written in `worktree` goes to `to` until it is sent.
    pub(super) fn pick_recipient(&mut self, worktree: WorktreeRef, to: SendTo) {
        self.recipients.picked.insert(worktree, to);
    }

    #[cfg(test)]
    pub(crate) fn pick_for_test(
        &mut self,
        worktree: WorktreeRef,
        session: SessionId,
        cx: &mut Context<Self>,
    ) {
        self.pick_recipient(worktree, SendTo::Chat(session));
        cx.notify();
    }

    /// What `worktree`'s pick was made for is gone.
    pub(super) fn unpick_recipient(&mut self, worktree: &WorktreeRef) {
        self.recipients.picked.remove(worktree);
    }

    pub(super) fn picked_recipients(&self) -> Vec<(WorktreeRef, SendTo)> {
        let picked = self.recipients.picked.iter();
        picked.map(|(w, to)| (w.clone(), *to)).collect()
    }

    /// There is someone to pick from.
    fn can_choose(&self) -> bool {
        !self.recipients.offered.chats.is_empty()
            && !self.pending().is_empty()
            && self.sending.is_none()
    }

    pub(super) fn choose_recipient(&mut self, cx: &mut Context<Self>) {
        if self.can_choose() {
            self.recipients.menu = Some(self.recipients.offered.clone());
            cx.notify();
        }
    }

    /// Closes the menu where what it was opened for is gone. The panel
    /// takes the keys it had.
    pub(super) fn close_stale_menu(&mut self) {
        if self.recipients.menu.is_some() && !self.can_choose() {
            self.recipients.menu = None;
            self.refocus = true;
        }
    }

    fn recipient_picked(&mut self, to: SendTo, cx: &mut Context<Self>) {
        self.recipients.menu = None;
        if let Some(worktree) = self.worktree.clone() {
            self.pick_recipient(worktree, to);
        }
        cx.notify();
    }

    /// The menu's rows: the chats the user started, those other chats
    /// started, then a new one.
    pub(super) fn recipient_items(&self, listed: &Offered) -> Vec<MenuItem<SendTo>> {
        let goes = self.goes().map(|g| g.to());
        let now = &self.recipients.offered.chats;
        let item = |was: &Chat| {
            let chat = now.iter().find(|c| c.to.id == was.to.id);
            let gone = chat.is_none();
            let chat = chat.unwrap_or(was);
            let to = SendTo::Chat(chat.to.id);
            let (glyph, color) = chat.glyph;
            MenuItem::action(chat.to.title.clone(), to)
                .icon(glyph.path(), 14.)
                .icon_color(color)
                .when_some(chat.to.harness, |item, harness| {
                    item.mark(harness_mark(harness))
                })
                .detail(match gone {
                    true => "gone".to_owned(),
                    false => chat.detail.clone(),
                })
                .enabled(!gone)
                .checked(goes == Some(to))
        };
        let (workers, own): (Vec<&Chat>, Vec<&Chat>) = listed.chats.iter().partition(|c| c.worker);
        let mut items: Vec<_> = own.iter().map(|c| item(c)).collect();
        if !own.is_empty() && !workers.is_empty() {
            items.push(MenuItem::heading("Started by other chats"));
        }
        items.extend(workers.iter().map(|c| item(c)));
        if let Some(harness) = listed.new {
            items.push(MenuItem::separator());
            items.push(
                MenuItem::action("New chat", SendTo::New)
                    .icon(Icon::Plus.path(), 14.)
                    .mark(harness_mark(harness))
                    .detail(crate::harness::short_name(harness))
                    .checked(goes == Some(SendTo::New)),
            );
        }
        items
    }

    /// Who gets them, which opens the menu to choose another. Where there
    /// is only a new chat, it just says so.
    pub(super) fn recipient_line(&self, cx: &mut Context<Self>) -> Option<Div> {
        let goes = self.goes()?;
        let chats = &self.recipients.offered.chats;
        let glyph = match &goes {
            Goes::Chat(to) => (chats.iter().find(|c| c.to.id == to.id)).map(|c| c.glyph),
            Goes::New(_) => Some((Icon::Plus, style::muted())),
        };
        let chooses = !chats.is_empty();
        let enabled = self.can_choose();
        let owner = (cx.entity_id(), "changes-send-menu");
        let picker = div()
            .id("changes-send-to")
            .relative()
            .min_w_0()
            .flex()
            .items_center()
            .gap(style::space::S6)
            .h(style::height::H26)
            .px(style::space::S6)
            .rounded(style::radius::R6)
            .debug_selector(|| "changes-send-to".to_owned())
            .text_color(style::text())
            .children(glyph.map(|(glyph, color)| {
                crate::icons::icon(glyph, style::icon::I14)
                    .flex_none()
                    .text_color(color)
            }))
            .child(div().min_w_0().truncate().child(goes.name().to_owned()))
            .when(chooses, |d| {
                d.child(
                    crate::icons::icon(Icon::ChevronDown, style::icon::I10)
                        .flex_none()
                        .text_color(style::muted()),
                )
                .children(crate::dev_control::maybe_target(|| "changes-send-to"))
                .tooltip_beside(|_, cx| {
                    crate::tooltip::keyed("Choose which chat gets them", Some("S"), cx)
                })
            })
            .when(self.recipients.menu.is_some(), |d| d.bg(style::hover()))
            .when(enabled, |d| {
                let this = cx.entity().downgrade();
                d.cursor_pointer()
                    .hover(|d| d.bg(style::hover()))
                    .on_menu_click(owner, move |_, _, cx| {
                        this.update(cx, |this, cx| this.choose_recipient(cx)).ok();
                    })
            });
        let menu = self.recipients.menu.as_ref().map(|listed| {
            let this = cx.entity().downgrade();
            let dismiss = this.clone();
            let panel = menu_panel(
                &self.recipient_items(listed),
                move |to: SendTo, _, cx| {
                    this.update(cx, |this, cx| this.recipient_picked(to, cx))
                        .ok();
                },
                move |_, cx| {
                    dismiss
                        .update(cx, |this, cx| {
                            this.recipients.menu = None;
                            cx.notify();
                        })
                        .ok();
                },
            )
            .described(96.)
            .owner(owner);
            let panel = match listed.chats.len() > FILTERED {
                true => panel.filterable("Filter chats"),
                false => panel,
            };
            div().absolute().top_0().left_0().child(
                anchored_menu(panel)
                    .id("changes-send-menu")
                    .anchor(gpui::Anchor::BottomLeft)
                    .offset_y(-style::r(4.)),
            )
        });
        Some(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(style::space::S4)
                .ty(style::ty::LABEL)
                .whitespace_nowrap()
                .child(
                    div()
                        .flex_none()
                        .pl(style::space::S6)
                        .text_color(style::muted())
                        .child("To"),
                )
                .child(
                    div()
                        .relative()
                        .min_w_0()
                        .flex()
                        .child(picker)
                        .children(menu),
                ),
        )
    }
}

/// Draws the agent's icon in a row, dimmed where it can't be picked.
fn harness_mark(harness: Harness) -> impl Fn(bool) -> gpui::AnyElement {
    move |enabled| {
        let (tone, opacity) = match enabled {
            true => (style::text(), 1.),
            false => (style::faint(), 0.4),
        };
        crate::harness::mark(harness, style::icon::I14, tone, opacity)
    }
}
