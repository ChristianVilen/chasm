//! The tab strip over the main area: the selected worktree's tabs in
//! order, numbered as ⌃F 1–9 will pick them, with a `+` for a new shell
//! tab and a chip for the worktree's popup shell. A new agent tab is the
//! sidebar header's `+`.

use chasm_model::{PaneId, WindowId};
use chasm_protocol::AttentionRank;
use chasm_ui::fade::Hover;
use chasm_ui::tip::Beside as _;
use gpui::{
    AnyElement, App, ClickEvent, Div, FontWeight, KeyBinding, MouseButton, MouseDownEvent,
    SharedString, Stateful, Window, actions, div, prelude::*, px,
};

use crate::icons::{Icon, icon};
use crate::prefix::Cmd;
use crate::sidebar::{self, Mark};
use crate::style;
use crate::style::Typed as _;
use crate::titlebar;
use crate::workspace::Tab;

actions!(tabs, [CommitRename, CancelRename]);

/// The key context around a tab's rename editor.
pub const RENAME_CONTEXT: &str = "TabRename";

pub fn init(cx: &mut App) {
    let ctx = format!("{RENAME_CONTEXT} > Editor");
    cx.bind_keys([
        KeyBinding::new("enter", CommitRename, Some(ctx.as_str())),
        KeyBinding::new("escape", CancelRename, Some(ctx.as_str())),
    ]);
}

pub const HEIGHT: f32 = 34.;

/// What a click in the strip asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TabEvent {
    Select(WindowId),
    /// Closes the tab with the panes it showed.
    Close(WindowId, Vec<PaneId>),
    Rename(WindowId),
    /// Opens the menu of the session the tab shows, at that point.
    Menu(WindowId, gpui::Point<gpui::Pixels>),
    NewShell,
    TogglePopup,
}

pub struct Props {
    pub tabs: Vec<Tab>,
    pub shell_target: Option<String>,
    pub can_act: bool,
    /// The tab being renamed and its editor.
    pub renaming: Option<(WindowId, AnyElement)>,
    /// The worktree's popup shell: what it runs and whether it runs.
    pub popup: Option<(String, bool)>,
    /// The strip's empty space moves the window.
    pub drag: titlebar::Drag,
    /// What starts the strip while it is the window's top row, the
    /// sidebar hidden: the window's controls and the sidebar's button.
    pub lead: Option<AnyElement>,
    /// The strip is as tall as the sidebar's top row, to centre the
    /// traffic lights in it.
    pub title_bar: bool,
}

type OnEvent = std::rc::Rc<dyn Fn(TabEvent, &mut Window, &mut App)>;

pub fn render(
    mut props: Props,
    on_event: impl Fn(TabEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let on_event: OnEvent = std::rc::Rc::new(on_event);
    let mut strip = div()
        .id("tabs")
        .flex_none()
        .h(style::r(HEIGHT))
        .when(props.title_bar, |d| d.min_h(px(titlebar::ROW_HEIGHT)))
        .flex()
        .items_stretch()
        // The first tab starts at the sidebar's edge, or after the lead,
        // so a selected one leaves no sliver of strip beside it.
        .bg(style::panel())
        .border_b_1()
        .border_color(style::border())
        .overflow_hidden();
    strip = strip.children(props.lead.take());
    let renaming = props.renaming.take();
    let mut renaming = renaming.map(|(id, editor)| (id, Some(editor)));
    // The tabs scroll sideways once they outgrow the strip; the buttons
    // stay in reach.
    let mut tabs = div()
        .id("tab-list")
        .flex()
        .items_stretch()
        .min_w_0()
        .overflow_x_scroll();
    for tab in &props.tabs {
        let editor = renaming
            .as_mut()
            .filter(|(id, _)| *id == tab.id)
            .and_then(|(_, e)| e.take());
        tabs = tabs.child(tab_element(tab, editor, props.can_act, &on_event));
    }
    strip = strip.child(chasm_ui::scroll_edges::shaded(tabs));
    let plus = |id: &'static str, glyph: Icon, label: &'static str, cmd: Cmd, event: TabEvent| {
        let on_event = on_event.clone();
        div()
            .id(id)
            .when_some(props.shell_target, |d, target| {
                d.children(crate::dev_control::maybe_target(|| target))
            })
            .group(id)
            .flex_none()
            .flex()
            .items_center()
            .px(style::r(10.))
            .tooltip_beside(move |_, cx| crate::tooltip::command(label, cmd, cx))
            .when(props.can_act, |d| {
                d.cursor_pointer()
                    .on_click(move |_: &ClickEvent, window, cx| on_event(event.clone(), window, cx))
            })
            .child(
                icon(glyph, style::icon::I13)
                    .text_color(style::faint())
                    .when(props.can_act, |i| {
                        i.group_hover(id, |s| s.text_color(style::text()))
                    }),
            )
    };
    strip = strip
        .child(plus(
            "tab-new-shell",
            Icon::Plus,
            "New window with a shell",
            Cmd::NewShellTab,
            TabEvent::NewShell,
        ))
        // Room to drag the window by however many tabs there are.
        .child(
            props
                .drag
                .area("tab-strip-space")
                .flex_1()
                .min_w(style::r(32.)),
        );
    if let Some((name, live)) = &props.popup {
        let on_event = on_event.clone();
        strip = strip.child(
            div()
                .id("tab-popup")
                .flex_none()
                .self_center()
                .flex()
                .items_center()
                .gap(style::r(6.))
                .h(style::r(22.))
                .mr(style::r(8.))
                .px(style::r(8.))
                .border_1()
                .border_color(style::border())
                .rounded(style::radius::R5)
                .ty(style::ty::CAPTION)
                .text_color(style::muted())
                .whitespace_nowrap()
                .cursor_pointer()
                .hover(|s| s.text_color(style::text()))
                .tooltip_beside(|_, cx| {
                    crate::tooltip::command("Show or hide the popup shell", Cmd::TogglePopup, cx)
                })
                // The window's own focus would otherwise land on the shell
                // before the popup records what to give focus back to.
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .on_click(move |_: &ClickEvent, window, cx| {
                    on_event(TabEvent::TogglePopup, window, cx)
                })
                .child(div().size(style::r(6.)).rounded_full().bg(if *live {
                    style::run()
                } else {
                    style::faint()
                }))
                .child(SharedString::from(format!("popup · {name}"))),
        );
    }
    strip
}

fn tab_element(
    tab: &Tab,
    editor: Option<AnyElement>,
    can_act: bool,
    on_event: &OnEvent,
) -> AnyElement {
    let id = tab.id;
    let tab_group = SharedString::from(format!("tab-group-{id}"));
    // An agent that needs the user underlines its tab, the active one too:
    // a split pane may be zoomed away. Only a hidden tab lights up.
    let urgent = tab.attention == Some(AttentionRank::NeedsYou);
    let attention = urgent && !tab.active;
    let unread = tab.attention == Some(AttentionRank::FinishedUnread);
    let fg = if tab.active {
        style::text()
    } else if attention {
        style::wait()
    } else if unread || tab.mark == Mark::Bell {
        style::text()
    } else {
        style::muted()
    };
    let mark = match &tab.agent {
        Some(agent) => {
            let (glyph, color) = sidebar::agent_glyph(Some(agent));
            crate::status_fade::status_glyph(agent.id, "tab", glyph, style::icon::I13, color)
        }
        None => icon(Icon::Terminal, style::icon::I13)
            .text_color(fg)
            .group_hover(tab_group.clone(), |s| s.text_color(style::text()))
            .into_any_element(),
    };
    let name = match editor {
        // Clicks in the editor are its own, not the tab's.
        Some(editor) => div()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .w(style::r(130.))
            .px(style::r(5.))
            .py(px(1.))
            .bg(style::well())
            .border_1()
            .border_color(style::accent())
            .rounded(style::radius::R4)
            .child(editor)
            .into_any_element(),
        None => div()
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .child(SharedString::from(tab.name.clone()))
            .into_any_element(),
    };
    // Only an agent other than Claude marks its tab, so the usual tab
    // stays as quiet as a terminal's.
    let harness = tab
        .agent
        .as_ref()
        .map(|a| a.harness)
        .filter(|h| *h != chasm_model::Harness::Claude)
        .map(|h| {
            div()
                .id(SharedString::from(format!("tab-harness-{id}")))
                .flex_none()
                .flex()
                .tooltip_beside(move |_, cx| crate::tooltip::text(h.display_name(), cx))
                .child(crate::harness::mark(
                    h,
                    style::icon::I14,
                    if tab.active {
                        style::muted()
                    } else {
                        style::faint()
                    },
                    if tab.active { 1. } else { 0.7 },
                ))
        });
    let flag = sidebar::mark_flag(tab.mark);
    let panes = (tab.panes.len() > 1).then(|| {
        div()
            .flex_none()
            .px(style::r(3.))
            .border_1()
            .border_color(style::border())
            .rounded(style::radius::R3)
            .ty(style::ty::MICRO)
            .text_color(style::faint())
            .child(SharedString::from(tab.panes.len().to_string()))
    });
    let on_close = on_event.clone();
    let shown = tab.panes.clone();
    let close_group = SharedString::from(format!("tab-close-{id}"));
    let closes_active = tab.active && can_act;
    let close = div()
        .id(close_group.clone())
        .group(close_group.clone())
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(style::r(16.))
        .rounded(style::radius::R3)
        .when(!tab.active, |d| Hover::revealed(d, &tab_group))
        .tooltip_beside(move |_, cx| {
            if closes_active {
                crate::tooltip::command("Close tab", Cmd::CloseTab, cx)
            } else {
                crate::tooltip::text("Close tab", cx)
            }
        })
        // Disabled, it still isn't a click on the tab.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .when(can_act, |d| {
            d.cursor_pointer()
                .hover(|s| s.bg(style::hover()))
                .active(|s| s.bg(style::press()))
                .on_click(move |_: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    on_close(TabEvent::Close(id, shown.clone()), window, cx)
                })
        })
        .child(
            icon(Icon::X, style::icon::I12)
                .text_color(style::faint())
                .when(can_act, |i| {
                    i.group_hover(close_group.clone(), |s| s.text_color(style::text()))
                }),
        );
    let on_select = on_event.clone();
    let on_rename = on_event.clone();
    let on_menu = on_event.clone();
    div()
        .id(SharedString::from(format!("tab-{id}")))
        .group(tab_group.clone())
        .relative()
        .flex_none()
        .max_w(style::r(240.))
        .flex()
        .items_center()
        .gap(style::r(7.))
        .pl(style::r(12.))
        .pr(style::r(10.))
        .border_r_1()
        .border_color(style::border())
        .ty(style::ty::LABEL)
        .whitespace_nowrap()
        .cursor_pointer()
        .text_color(fg)
        .when(tab.active, |d| d.bg(style::bg()))
        .when(attention, |d| d.bg(style::alpha(style::wait(), 0.08)))
        .when(!tab.active, |d| {
            d.hover(|s| s.text_color(style::text()))
                .active(|s| s.bg(style::bg()).text_color(style::strong()))
        })
        .on_mouse_down(
            MouseButton::Left,
            move |event: &MouseDownEvent, window, cx| {
                // The window's own focus would otherwise land on the
                // shell, over the rename editor or the selected pane.
                window.prevent_default();
                if event.click_count == 2 {
                    on_rename(TabEvent::Rename(id), window, cx);
                } else {
                    on_select(TabEvent::Select(id), window, cx);
                }
            },
        )
        .on_mouse_down(
            MouseButton::Right,
            move |event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                window.prevent_default();
                on_menu(TabEvent::Menu(id, event.position), window, cx);
            },
        )
        .child(Hover::probe(tab_group))
        .children(tab.active.then(|| {
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(style::r(2.))
                .bg(style::accent())
        }))
        .children(urgent.then(|| {
            div()
                .absolute()
                .bottom_0()
                .left_0()
                .right_0()
                .h(style::r(2.))
                .bg(style::wait())
        }))
        .child(
            div()
                .flex_none()
                .ty(style::ty::CAPTION.mono())
                .font_weight(FontWeight::MEDIUM)
                .text_color(if tab.active {
                    style::accent()
                } else {
                    style::faint()
                })
                .child(SharedString::from(tab.number.to_string())),
        )
        .child(mark)
        .child(name)
        .children(harness)
        .children(flag)
        .children(panes)
        .child(close)
        .into_any_element()
}
