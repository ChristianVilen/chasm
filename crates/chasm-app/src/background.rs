//! Running on without a window on Linux, while `ui.keep_running` is on: the
//! setting as it changes, and the tray icon that shows for as long.
//!
//! An app nobody sees must be reachable. The icon opens the window and
//! quits, but not every desktop shows one, so what counts is that a second
//! launch reaches this app ([`crate::instance::reachable`]): without that,
//! closing the last window quits whatever the setting says. Turning the
//! setting off while no window is open quits too.

use chasm_client::View;
use chasm_core::channel::{Channel, ChannelPaths};
use chasm_protocol::Topic;
use gpui::{App, AppContext as _, Context, Entity, Global, Subscription, Task};

use crate::app_window;
use crate::notifications::Notifier;
use crate::sync::{Lease, SyncHub};
use crate::tray::{Event, Tray};

/// What the icon's owner needs of the channel.
struct Names {
    id: String,
    title: String,
}

pub struct Background {
    /// `ui.keep_running`, as last heard.
    on: bool,
    /// `None` for an app that shows no icon, as one under dev control.
    names: Option<Names>,
    icon: Option<Icon>,
    /// The agents that need the user.
    needs: usize,
    workspace: Lease,
    _follow: Subscription,
}

struct Icon {
    tray: Tray,
    /// Whether the desktop shows it, once that is known.
    hosted: Option<bool>,
    _events: Task<()>,
}

struct GlobalBackground(Entity<Background>);

impl Global for GlobalBackground {}

/// `ui.keep_running` in the config file as it is now, for an app that
/// chasmd hasn't told yet.
pub fn configured(channel: &Channel) -> bool {
    app_window::configured(channel.as_str()).is_some_and(|config| config.ui.keep_running)
}

/// Follows the setting: after [`SyncHub::init`] and [`Notifier::init`].
/// `title` names the icon, if this app is to have one.
pub fn init(paths: &ChannelPaths, title: Option<String>, cx: &mut App) {
    let hub = SyncHub::global(cx);
    let on = configured(&paths.channel);
    let names = title.map(|title| Names {
        id: paths.channel.desktop_id(),
        title,
    });
    let needs = Notifier::badge(cx).unwrap_or_default();
    let background = cx.new(|cx| {
        let workspace = hub.update(cx, |hub, cx| hub.acquire(Topic::Workspace {}, cx));
        let follow = cx.observe(workspace.cell(), |this: &mut Background, _, cx| {
            this.config_changed(cx)
        });
        let mut this = Background {
            on: false,
            names,
            icon: None,
            needs,
            workspace,
            _follow: follow,
        };
        this.set_on(on, cx);
        this
    });
    cx.set_global(GlobalBackground(background));
}

/// Says when the setting or the icon changes.
pub fn try_global(cx: &App) -> Option<Entity<Background>> {
    cx.try_global::<GlobalBackground>().map(|g| g.0.clone())
}

/// Whether the setting is on.
pub fn on(cx: &App) -> bool {
    try_global(cx).is_some_and(|b| b.read(cx).on)
}

/// Whether the icon should show and the desktop has no place for it.
pub fn unseen(cx: &App) -> bool {
    try_global(cx)
        .is_some_and(|b| (b.read(cx).icon.as_ref()).is_some_and(|icon| icon.hosted == Some(false)))
}

/// `count` agents need the user now.
pub fn set_needs(count: usize, cx: &mut App) {
    let Some(background) = try_global(cx) else {
        return;
    };
    background.update(cx, |this, _| {
        this.needs = count;
        if let Some(icon) = &this.icon {
            icon.tray.set_needs(count);
        }
    });
}

impl Background {
    fn config_changed(&mut self, cx: &mut Context<Self>) {
        // What was last heard goes on while chasmd is away.
        let on = match SyncHub::global(cx).read(cx).view(&self.workspace) {
            Some((View::Workspace(view), _)) => view.config.as_ref().map(|c| c.keep_running),
            _ => None,
        };
        if let Some(on) = on.filter(|on| *on != self.on) {
            self.set_on(on, cx);
        }
    }

    fn set_on(&mut self, on: bool, cx: &mut Context<Self>) {
        let was = std::mem::replace(&mut self.on, on);
        self.icon = match (&self.names, on) {
            (Some(names), true) => {
                let (tray, events) = Tray::start(names.id.clone(), names.title.clone(), self.needs);
                let events = cx.spawn(async move |this, cx| {
                    while let Ok(event) = events.recv().await {
                        if this.update(cx, |this, cx| this.told(event, cx)).is_err() {
                            break;
                        }
                    }
                });
                Some(Icon {
                    tray,
                    hosted: None,
                    _events: events,
                })
            }
            _ => None,
        };
        cx.notify();
        if was && !on {
            cx.defer(app_window::quit_unless_open);
        }
    }

    fn told(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Hosted(hosted) => {
                if let Some(icon) = &mut self.icon {
                    icon.hosted = Some(hosted);
                }
                cx.notify();
            }
            Event::Open(token) => cx.defer(|cx| Notifier::bring_forward(token, cx)),
            Event::Quit => cx.defer(app_window::quit_from_outside),
        }
    }
}
