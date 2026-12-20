//! Freedesktop notifications. Keep one connection for posts and actions
//! (some servers unicast clicks to the posting client). Only a live app
//! can follow clicks. A new service owner has a fresh set of IDs.

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::time::Duration;

use async_channel::{Receiver, Sender};
use futures_lite::{StreamExt, future};
use zbus::{Connection, Message, Proxy, Result, proxy::SignalStream, zvariant::Value};

use super::{ClickSender, Content, Native, Status};

#[cfg(test)]
#[path = "linux_tests.rs"]
mod tests;

const SERVICE: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct System {
    clicks: OnceCell<ClickSender>,
    worker: RefCell<Option<Sender<Command>>>,
}

enum Command {
    Post(String, Content),
    Dismiss(String),
}

impl Native for System {
    fn supported(&self) -> bool {
        true
    }

    fn listen(&self, clicks: ClickSender) {
        self.clicks.set(clicks).ok();
    }

    fn post(&self, identifier: &str, content: &Content) {
        let mut worker = self.worker.borrow_mut();
        let tx = worker.get_or_insert_with(|| {
            let (tx, rx) = async_channel::bounded(64);
            let clicks = self.clicks.get().expect("listen before post").clone();
            if let Err(error) = std::thread::Builder::new()
                .name("chasm-notifications".into())
                .spawn(move || future::block_on(run(rx, clicks, Connection::session)))
            {
                eprintln!("chasm: cannot start notification worker: {error}");
            }
            tx
        });
        if tx
            .try_send(Command::Post(identifier.into(), content.clone()))
            .is_err()
        {
            if tx.is_closed() {
                worker.take();
            }
            eprintln!("chasm: notification worker unavailable or busy");
        }
    }

    fn dismiss(&self, identifier: &str) {
        if let Some(tx) = self.worker.borrow().as_ref() {
            tx.try_send(Command::Dismiss(identifier.into())).ok();
        }
    }

    fn stop(&self) {
        self.worker.take();
    }

    // Freedesktop has no permission prompt or permission query. The server
    // can refuse or silently suppress any individual delivery.
    fn request_authorization(
        &self,
        done: Box<dyn FnOnce(std::result::Result<bool, String>) + Send>,
    ) {
        done(Ok(true));
    }

    /// Unavailable when no notification server runs or can be started.
    fn status(&self, done: Box<dyn FnOnce(Status) + Send>) {
        let probe = move || {
            let served = future::block_on(served(Connection::session));
            done(if served {
                Status::Authorized {
                    alerts: true,
                    badges: false,
                }
            } else {
                Status::Unavailable
            });
        };
        if let Err(error) = std::thread::Builder::new()
            .name("chasm-notification-status".into())
            .spawn(probe)
        {
            eprintln!("chasm: cannot look for a notification server: {error}");
        }
    }

    fn set_badge_label(&self, _: Option<&str>) {}
    fn badge_label(&self) -> Option<String> {
        None
    }
}

struct Shown {
    id: u32,
    tag: String,
    token: Option<String>,
    posted: zbus::message::Sequence,
}

struct Desktop {
    proxy: Proxy<'static>,
    signals: SignalStream<'static>,
    owner: Option<zbus::names::OwnedUniqueName>,
    shown: Vec<Shown>,
}

impl Desktop {
    async fn new(connection: Connection) -> Result<Self> {
        let proxy = Proxy::new_owned(connection, SERVICE, PATH, SERVICE).await?;
        let signals = proxy.receive_all_signals().await?;
        Ok(Self {
            proxy,
            signals,
            owner: None,
            shown: Vec::new(),
        })
    }

    async fn send(&mut self, command: Command, rx: &Receiver<Command>) -> Result<()> {
        if let Command::Dismiss(tag) = &command
            && !self.shown.iter().any(|s| s.tag == *tag)
        {
            return Ok(());
        }
        // GetCapabilities also starts an activatable service. Address the
        // reply's unique sender so a restart can't redirect a replacement.
        let reply = self.proxy.call_method("GetCapabilities", &()).await?;
        let owner = reply
            .header()
            .sender()
            .ok_or(zbus::Error::MissingField)?
            .to_owned();
        if self.owner.as_deref() != Some(&owner) {
            self.shown.clear();
            self.owner = Some(owner.clone().into());
        }
        let server = Proxy::new(self.proxy.connection(), owner, PATH, SERVICE).await?;
        let tag = match &command {
            Command::Post(tag, _) | Command::Dismiss(tag) => tag,
        };
        let prior = self.shown.iter().find(|s| s.tag == *tag).map(|s| s.id);
        let Command::Post(tag, content) = command else {
            if let Some(id) = prior {
                self.shown.retain(|s| s.id != id);
                server.call_method("CloseNotification", &(id,)).await?;
            }
            return Ok(());
        };
        let capabilities: Vec<String> = reply.body().deserialize()?;
        let has = |name| capabilities.iter().any(|c| c == name);
        let actions: &[&str] = if has("actions") {
            &["default", "Open"]
        } else {
            &[]
        };
        let entry = desktop_entry(&tag);
        let hints = HashMap::from([
            ("desktop-entry", Value::from(entry.as_str())),
            ("suppress-sound", Value::from(true)),
        ]);
        let (summary, text) = texts(&content, has("body"), has("body-markup"));
        // Opt-out drops the sender, including while capabilities are pending.
        if rx.is_closed() {
            return Ok(());
        }
        let reply = server
            .call_method(
                "Notify",
                &(
                    "Chasm",
                    prior.unwrap_or_default(),
                    entry.as_str(),
                    summary.as_str(),
                    text.as_str(),
                    actions,
                    hints,
                    -1_i32,
                ),
            )
            .await?;
        let id: u32 = reply.body().deserialize()?;
        self.shown.retain(|s| s.tag != tag && s.id != id);
        if id != 0 {
            self.shown.push(Shown {
                id,
                tag,
                token: None,
                posted: reply.recv_position(),
            });
        }
        Ok(())
    }

    fn follow(&mut self, signal: Message, clicks: &ClickSender) {
        let header = signal.header();
        // SignalStream follows the well-known name across restarts.
        if header.sender() != self.owner.as_deref() {
            return;
        }
        let body = signal.body();
        let Some(member) = header.member() else {
            return;
        };
        let (id, value) = match member.as_str() {
            "NotificationClosed" => {
                if let Ok((id, _)) = body.deserialize::<(u32, u32)>() {
                    self.shown
                        .retain(|s| s.id != id || signal.recv_position() < s.posted);
                }
                return;
            }
            "ActivationToken" | "ActionInvoked" => {
                let Ok(pair) = body.deserialize::<(u32, String)>() else {
                    return;
                };
                pair
            }
            _ => return,
        };
        let Some(shown) = self
            .shown
            .iter_mut()
            .find(|s| s.id == id && s.posted < signal.recv_position())
        else {
            return;
        };
        if member.as_str() == "ActivationToken" {
            shown.token = (!value.is_empty()).then_some(value);
        } else if value == "default" {
            clicks
                .try_send((shown.tag.clone(), shown.token.take()))
                .ok();
        }
    }
}

/// The summary and body text a server shows of `content`: the title as
/// the summary, the subtitle as the body's first line. A server without
/// bodies gets the title alone; one that reads markup gets it escaped.
fn texts(content: &Content, body: bool, markup: bool) -> (String, String) {
    let summary = match content.title.as_str() {
        "" => "Chasm".to_owned(),
        title => title.to_owned(),
    };
    if !body {
        return (summary, String::new());
    }
    let text = [content.subtitle.as_str(), content.body.as_str()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    if !markup {
        return (summary, text);
    }
    let escaped = text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    (summary, escaped)
}

/// Whether the session bus has a notification server, running or
/// activatable.
async fn served(connect: impl AsyncFn() -> Result<Connection>) -> bool {
    let look = async {
        let bus = zbus::fdo::DBusProxy::new(&connect().await?).await?;
        let name = zbus::names::BusName::try_from(SERVICE)?;
        if bus.name_has_owner(name).await? {
            return Ok(true);
        }
        let activatable = bus.list_activatable_names().await?;
        Ok::<_, zbus::Error>(activatable.iter().any(|n| n.as_str() == SERVICE))
    };
    let timeout = async {
        async_io::Timer::after(TIMEOUT).await;
        Err(zbus::Error::Failure(
            "looking for a notification server timed out".into(),
        ))
    };
    match future::or(look, timeout).await {
        Ok(served) => served,
        Err(error) => {
            eprintln!("chasm: no notification server: {error}");
            false
        }
    }
}

/// The desktop entry of the channel that posts as `tag`, so the server
/// shows that channel's icon and settings.
fn desktop_entry(tag: &str) -> String {
    let channel = super::Tag::parse(tag)
        .and_then(|tag| chasm_core::channel::Channel::parse(tag.channel()).ok())
        .unwrap_or_else(|| chasm_core::channel::Channel::parse("stable").unwrap());
    channel.desktop_id()
}

async fn run(
    rx: Receiver<Command>,
    clicks: ClickSender,
    connect: impl AsyncFn() -> Result<Connection>,
) {
    let mut desktop: Option<Desktop> = None;
    while !rx.is_closed() {
        let command = if let Some(service) = &mut desktop {
            let next = future::or(async { Err(service.signals.next().await) }, async {
                Ok(rx.recv().await)
            })
            .await;
            match next {
                Ok(command) => command,
                Err(Some(signal)) => {
                    service.follow(signal, &clicks);
                    continue;
                }
                Err(None) => {
                    desktop = None;
                    continue;
                }
            }
        } else {
            rx.recv().await
        };
        let Ok(command) = command else { break };
        let send = async {
            let service = match &mut desktop {
                Some(service) => service,
                empty => empty.insert(Desktop::new(connect().await?).await?),
            };
            if rx.is_closed() {
                return Ok(());
            }
            service.send(command, &rx).await
        };
        let timeout = async {
            async_io::Timer::after(TIMEOUT).await;
            Err(zbus::Error::Failure(
                "desktop notification timed out".into(),
            ))
        };
        if let Err(error) = future::or(send, timeout).await {
            eprintln!("chasm: desktop notification unavailable: {error}");
            // A refused post doesn't invalidate earlier banners.
            if !matches!(error, zbus::Error::MethodError(..)) {
                desktop = None;
            }
        }
    }
}
