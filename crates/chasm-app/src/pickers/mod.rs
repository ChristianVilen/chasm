//! The pickers for a session's harness, model, reasoning effort and
//! permission mode: what each offers, how its value reads and its menu.
//! They hold no value and act on nothing themselves: the view that shows
//! one gives it the value and is told of the choice. A chat gives them
//! what its session's agent reports, an automation's editor what its machine
//! says.

use chasm_ui::menu::{MenuItem, MenuTrigger as _, anchored_menu, menu_panel};
use gpui::{Context, Div, Stateful, div, prelude::*};

use crate::style;

pub(crate) mod effort;
pub(crate) mod harness;
pub(crate) mod mode;
pub(crate) mod model;

/// A pill's text: its label, the shorter one it gives way to, and the
/// note on what the next turn takes, if any.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct PillText {
    pub label: String,
    pub short: String,
    pub note: Option<String>,
}

/// A picker's menu: its element's and owner's ID, and how it draws.
#[derive(Clone, Copy)]
pub(crate) struct Menu {
    pub id: &'static str,
    /// The placeholder of its filter, if it has one.
    pub filter: Option<&'static str>,
    /// Draws the items on one line each, their names this wide.
    pub described: Option<f32>,
    /// Whether it opens under its control rather than over it.
    pub below: bool,
}

/// What the user did with a picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum On<A> {
    /// Clicked its control, which opens the menu or closes it.
    Toggle,
    /// Left the menu without a choice.
    Dismiss,
    Choose(A),
}

/// `control` with `menu` on it, which shows `items` while `open`. `on` is
/// told what the user does, and keeps whether it is open. A control that
/// isn't `enabled` opens nothing.
pub(crate) fn with_menu<V: 'static, A: Clone + 'static>(
    control: Stateful<Div>,
    menu: Menu,
    enabled: bool,
    open: bool,
    items: impl FnOnce() -> Vec<MenuItem<A>>,
    on: impl Fn(&mut V, On<A>, &mut Context<V>) + Clone + 'static,
    cx: &Context<V>,
) -> Div {
    let owner = (cx.entity_id(), menu.id);
    let panel = (enabled && open).then(|| {
        let this = cx.entity().downgrade();
        let (dismissed, dismiss) = (this.clone(), on.clone());
        let choose = on.clone();
        let panel = menu_panel(
            &items(),
            move |value: A, _, cx| {
                this.update(cx, |this, cx| choose(this, On::Choose(value), cx))
                    .ok();
            },
            move |_, cx| {
                dismissed
                    .update(cx, |this, cx| dismiss(this, On::Dismiss, cx))
                    .ok();
            },
        )
        .owner(owner);
        let panel = match menu.filter {
            Some(placeholder) => panel.filterable(placeholder),
            None => panel,
        };
        let panel = match menu.described {
            Some(width) => panel.described(width),
            None => panel,
        };
        let (anchor, gap) = match menu.below {
            true => (gpui::Anchor::TopLeft, style::r(4.)),
            false => (gpui::Anchor::BottomLeft, -style::r(4.)),
        };
        let panel = anchored_menu(panel)
            .id(menu.id)
            .anchor(anchor)
            .offset_y(gap);
        div()
            .absolute()
            .left_0()
            .map(|d| match menu.below {
                true => d.bottom_0(),
                false => d.top_0(),
            })
            .child(panel)
    });
    let control = control.when(enabled, |c| {
        c.cursor_pointer()
            .hover(|s| s.bg(style::hover()))
            .on_menu_click(
                owner,
                cx.listener(move |this, _, _, cx| on(this, On::Toggle, cx)),
            )
    });
    div().relative().child(control).children(panel)
}

/// A row of a picker's menu.
pub(crate) fn item<A>(
    label: String,
    subtitle: Option<&'static str>,
    checked: bool,
    action: A,
) -> MenuItem<A> {
    MenuItem::action(label, action)
        .checked(checked)
        .when_some(subtitle, MenuItem::subtitle)
}
