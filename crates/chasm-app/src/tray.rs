//! The icon in the Linux system tray: a StatusNotifierItem and its
//! com.canonical.dbusmenu menu, served over the session bus.
//!
//! [`Tray::start`] serves them until the [`Tray`] is dropped. The icon has a
//! dot while agents need the user. Whether anything shows it is the
//! desktop's to say: a watcher keeps the items and a host, such as a panel,
//! draws them. Each may come, go and come back at any time, and GNOME has
//! neither without an extension.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use async_channel::{Receiver, Sender};
use futures_lite::{StreamExt as _, future};
use zbus::object_server::SignalEmitter;
use zbus::proxy::CacheProperties;
use zbus::zvariant::{ObjectPath, OwnedValue, Value};
use zbus::{Connection, Proxy, fdo, interface};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const ITEM_PATH: &str = "/StatusNotifierItem";
const MENU_PATH: &str = "/MenuBar";

/// What the tray tells the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The user asks for the window, with the desktop's activation token.
    Open(Option<String>),
    Quit,
    /// Whether the desktop shows tray icons now.
    Hosted(bool),
}

/// The icon in the tray, which goes when this is dropped.
pub struct Tray {
    needs: Sender<usize>,
}

impl Tray {
    /// Shows an icon named `id` to the desktop and `title` to the user, with
    /// a dot if `needs` agents need them. The events come until it is
    /// dropped or the session bus goes.
    pub fn start(id: String, title: String, needs: usize) -> (Self, Receiver<Event>) {
        let (tx, rx) = async_channel::unbounded();
        let (events, told) = async_channel::unbounded();
        let served = async move {
            if let Err(err) = serve(id, title, needs, rx, &events, Connection::session()).await {
                eprintln!("chasm-app: no tray icon: {err}");
            }
            let _ = events.send(Event::Hosted(false)).await;
        };
        if let Err(err) = std::thread::Builder::new()
            .name("chasm-tray".into())
            .spawn(move || future::block_on(served))
        {
            eprintln!("chasm-app: no tray icon: {err}");
        }
        (Self { needs: tx }, told)
    }

    /// `count` agents need the user now.
    pub fn set_needs(&self, count: usize) {
        let _ = self.needs.try_send(count);
    }
}

/// What a wait in [`serve`] ends with.
enum Next {
    Needs(usize),
    /// The watcher came, went or was replaced.
    Watcher,
    /// The watcher got or lost a host.
    Host,
    /// The [`Tray`] was dropped, or the bus is gone.
    End,
}

async fn serve(
    id: String,
    title: String,
    needs: usize,
    changes: Receiver<usize>,
    events: &Sender<Event>,
    connect: impl Future<Output = zbus::Result<Connection>>,
) -> zbus::Result<()> {
    let bus = connect.await?;
    let state = Arc::new(Mutex::new(State {
        needs,
        token: None,
        events: events.clone(),
    }));
    let item = Item {
        id,
        title,
        state: state.clone(),
    };
    let server = bus.object_server();
    server.at(ITEM_PATH, item).await?;
    server
        .at(
            MENU_PATH,
            Menu {
                state: state.clone(),
            },
        )
        .await?;
    let item = server.interface::<_, Item>(ITEM_PATH).await?;

    let names = fdo::DBusProxy::new(&bus).await?;
    let mut owners = names
        .receive_name_owner_changed_with_args(&[(0, WATCHER)])
        .await?;
    let watcher: Proxy = zbus::proxy::Builder::new(&bus)
        .destination(WATCHER)?
        .path(WATCHER_PATH)?
        .interface(WATCHER)?
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    let mut signals = watcher.receive_all_signals().await?;

    let mut next = Next::Watcher;
    loop {
        match next {
            Next::Needs(count) => {
                state.lock().unwrap().needs = count;
                let to = item.signal_emitter();
                Item::new_status(to, status(count)).await?;
                Item::new_icon(to).await?;
                Item::new_attention_icon(to).await?;
                Item::new_tool_tip(to).await?;
            }
            Next::Watcher => {
                // Without a watcher the call fails, and it comes back here
                // once there is one.
                let name = bus.unique_name().map(|n| n.as_str()).unwrap_or_default();
                let _ = watcher
                    .call_method("RegisterStatusNotifierItem", &(name,))
                    .await;
                let _ = events.send(Event::Hosted(hosted(&watcher).await)).await;
            }
            Next::Host => {
                let _ = events.send(Event::Hosted(hosted(&watcher).await)).await;
            }
            Next::End => break,
        }
        next = future::or(
            async { changes.recv().await.map_or(Next::End, Next::Needs) },
            future::or(
                async { owners.next().await.map_or(Next::End, |_| Next::Watcher) },
                async {
                    loop {
                        let Some(signal) = signals.next().await else {
                            return Next::End;
                        };
                        // Other apps' icons come and go too.
                        let header = signal.header();
                        if (header.member())
                            .is_some_and(|m| m.as_str().starts_with("StatusNotifierHost"))
                        {
                            return Next::Host;
                        }
                    }
                },
            ),
        )
        .await;
    }
    bus.close().await
}

async fn hosted(watcher: &Proxy<'_>) -> bool {
    (watcher.get_property("IsStatusNotifierHostRegistered").await).unwrap_or(false)
}

struct State {
    needs: usize,
    /// The activation token that came before the click it is for.
    token: Option<String>,
    events: Sender<Event>,
}

impl State {
    fn open(&mut self) {
        let _ = self.events.try_send(Event::Open(self.token.take()));
    }
}

/// `width`, `height` and the pixels as ARGB, big endian.
type Pixmap = (i32, i32, Vec<u8>);

/// The sizes hosts draw at, up to twice the usual.
const SIZES: [u32; 7] = [16, 22, 24, 32, 44, 48, 64];

/// [`chasm_ui::tokens`]'s colour for what waits on the user, in the default
/// scheme: the tray is the desktop's, not the app theme's.
const DOT: [u8; 3] = [0xf2, 0xb1, 0x55];

static PLAIN: LazyLock<Vec<Pixmap>> = LazyLock::new(|| pixmaps(false));
static DOTTED: LazyLock<Vec<Pixmap>> = LazyLock::new(|| pixmaps(true));

fn pixmaps(dotted: bool) -> Vec<Pixmap> {
    let Some(icon) = crate::linux::window_icon() else {
        return Vec::new();
    };
    SIZES
        .iter()
        .map(|&side| {
            let filter = image::imageops::FilterType::Lanczos3;
            let mut small = image::imageops::resize(&*icon, side, side, filter);
            if dotted {
                dot(&mut small);
            }
            let argb = small.pixels().flat_map(|p| {
                let [r, g, b, a] = p.0;
                [a, r, g, b]
            });
            (side as i32, side as i32, argb.collect())
        })
        .collect()
}

/// Puts a dot in the icon's lower right corner, in a gap cut out of it so
/// that it stands off the icon on a light and a dark panel.
fn dot(icon: &mut image::RgbaImage) {
    let side = icon.width() as f32;
    let radius = side * 0.22;
    let gap = (side * 0.06).max(1.);
    let centre = side - radius;
    for (x, y, pixel) in icon.enumerate_pixels_mut() {
        let far = (x as f32 + 0.5 - centre).hypot(y as f32 + 0.5 - centre);
        // How much of the pixel a disc of `r` covers.
        let covers = |r: f32| (r + 0.5 - far).clamp(0., 1.);
        let (inside, cut) = (covers(radius), covers(radius + gap));
        let left = f32::from(pixel.0[3]) * (1. - cut);
        let alpha = 255. * inside + left * (1. - inside);
        if alpha <= 0. {
            pixel.0 = [0; 4];
            continue;
        }
        for (channel, dot) in pixel.0.iter_mut().zip(DOT) {
            let mixed = f32::from(dot) * 255. * inside + f32::from(*channel) * left * (1. - inside);
            *channel = (mixed / alpha).round() as u8;
        }
        pixel.0[3] = alpha.round() as u8;
    }
}

fn status(needs: usize) -> &'static str {
    if needs > 0 {
        "NeedsAttention"
    } else {
        "Active"
    }
}

/// What the icon's tooltip says under its title.
fn told(needs: usize) -> String {
    match needs {
        0 => String::new(),
        1 => "1 agent needs you".to_owned(),
        n => format!("{n} agents need you"),
    }
}

struct Item {
    id: String,
    title: String,
    state: Arc<Mutex<State>>,
}

impl Item {
    fn needs(&self) -> usize {
        self.state.lock().unwrap().needs
    }
}

// Calls are handled in the order they come: the token of a click is sent
// in a call of its own before it.
#[interface(name = "org.kde.StatusNotifierItem", spawn = false)]
impl Item {
    fn provide_xdg_activation_token(&self, token: String) {
        self.state.lock().unwrap().token = Some(token).filter(|t| !t.is_empty());
    }

    fn activate(&self, _x: i32, _y: i32) {
        self.state.lock().unwrap().open();
    }

    fn secondary_activate(&self, _x: i32, _y: i32) {
        self.state.lock().unwrap().open();
    }

    /// Hosts draw the menu themselves.
    fn context_menu(&self, _x: i32, _y: i32) {}

    fn scroll(&self, _delta: i32, _orientation: String) {}

    #[zbus(property)]
    fn category(&self) -> &'static str {
        "ApplicationStatus"
    }

    #[zbus(property)]
    fn id(&self) -> &str {
        &self.id
    }

    #[zbus(property)]
    fn title(&self) -> &str {
        &self.title
    }

    #[zbus(property)]
    fn status(&self) -> &'static str {
        status(self.needs())
    }

    #[zbus(property)]
    fn window_id(&self) -> i32 {
        0
    }

    /// None: the icon theme has the app's icon only where it is installed.
    #[zbus(property)]
    fn icon_name(&self) -> &'static str {
        ""
    }

    /// With the dot too, as some hosts don't show the attention icon.
    #[zbus(property)]
    fn icon_pixmap(&self) -> Vec<Pixmap> {
        match self.needs() {
            0 => PLAIN.clone(),
            _ => DOTTED.clone(),
        }
    }

    #[zbus(property)]
    fn overlay_icon_name(&self) -> &'static str {
        ""
    }

    #[zbus(property)]
    fn overlay_icon_pixmap(&self) -> Vec<Pixmap> {
        Vec::new()
    }

    #[zbus(property)]
    fn attention_icon_name(&self) -> &'static str {
        ""
    }

    #[zbus(property)]
    fn attention_icon_pixmap(&self) -> Vec<Pixmap> {
        DOTTED.clone()
    }

    #[zbus(property)]
    fn attention_movie_name(&self) -> &'static str {
        ""
    }

    #[zbus(property)]
    fn tool_tip(&self) -> (String, Vec<Pixmap>, String, String) {
        let text = told(self.needs());
        (String::new(), Vec::new(), self.title.clone(), text)
    }

    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn menu(&self) -> ObjectPath<'static> {
        ObjectPath::from_static_str_unchecked(MENU_PATH)
    }

    #[zbus(signal)]
    async fn new_icon(to: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_attention_icon(to: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_tool_tip(to: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_status(to: &SignalEmitter<'_>, status: &str) -> zbus::Result<()>;
}

type Properties = HashMap<&'static str, Value<'static>>;
/// An entry's ID, properties and children.
type Layout = (i32, Properties, Vec<Value<'static>>);

const ROOT: i32 = 0;
const OPEN: i32 = 1;
const SEPARATOR: i32 = 2;
const QUIT: i32 = 3;

fn entry(id: i32) -> Option<Properties> {
    let label = |text: &'static str| Properties::from([("label", Value::from(text))]);
    Some(match id {
        ROOT => Properties::from([("children-display", Value::from("submenu"))]),
        OPEN => label("Open Chasm"),
        SEPARATOR => Properties::from([("type", Value::from("separator"))]),
        QUIT => label("Quit"),
        _ => return None,
    })
}

/// The icon's menu, which never changes.
struct Menu {
    state: Arc<Mutex<State>>,
}

impl Menu {
    fn clicked(&self, id: i32, event: &str) {
        let mut state = self.state.lock().unwrap();
        match (event, id) {
            ("clicked", OPEN) => state.open(),
            ("clicked", QUIT) => {
                let _ = state.events.try_send(Event::Quit);
            }
            _ => {}
        }
    }
}

#[interface(name = "com.canonical.dbusmenu", spawn = false)]
impl Menu {
    fn get_layout(
        &self,
        parent_id: i32,
        recursion_depth: i32,
        _property_names: Vec<String>,
    ) -> fdo::Result<(u32, Layout)> {
        let of = entry(parent_id)
            .ok_or_else(|| fdo::Error::InvalidArgs(format!("no entry {parent_id}")))?;
        let children = match (parent_id, recursion_depth) {
            (ROOT, depth) if depth != 0 => [OPEN, SEPARATOR, QUIT]
                .into_iter()
                .filter_map(|id| Some(Value::from((id, entry(id)?, Vec::<Value>::new()))))
                .collect(),
            _ => Vec::new(),
        };
        Ok((1, (parent_id, of, children)))
    }

    fn get_group_properties(
        &self,
        ids: Vec<i32>,
        _property_names: Vec<String>,
    ) -> Vec<(i32, Properties)> {
        let ids = match ids.is_empty() {
            true => vec![ROOT, OPEN, SEPARATOR, QUIT],
            false => ids,
        };
        (ids.into_iter())
            .filter_map(|id| Some((id, entry(id)?)))
            .collect()
    }

    fn get_property(&self, id: i32, name: String) -> fdo::Result<OwnedValue> {
        let value = entry(id).and_then(|mut of| of.remove(name.as_str()));
        let value = value.ok_or_else(|| fdo::Error::InvalidArgs(format!("no {name} of {id}")))?;
        value
            .try_into()
            .map_err(|e: zbus::zvariant::Error| fdo::Error::Failed(e.to_string()))
    }

    fn event(&self, id: i32, event_id: String, _data: OwnedValue, _timestamp: u32) {
        self.clicked(id, &event_id);
    }

    fn event_group(&self, events: Vec<(i32, String, OwnedValue, u32)>) -> Vec<i32> {
        let mut unknown = Vec::new();
        for (id, event, _, _) in events {
            match entry(id) {
                Some(_) => self.clicked(id, &event),
                None => unknown.push(id),
            }
        }
        unknown
    }

    fn about_to_show(&self, _id: i32) -> bool {
        false
    }

    fn about_to_show_group(&self, _ids: Vec<i32>) -> (Vec<i32>, Vec<i32>) {
        (Vec::new(), Vec::new())
    }

    #[zbus(property)]
    fn version(&self) -> u32 {
        3
    }

    #[zbus(property)]
    fn text_direction(&self) -> &'static str {
        "ltr"
    }

    #[zbus(property)]
    fn status(&self) -> &'static str {
        "normal"
    }

    #[zbus(property)]
    fn icon_theme_path(&self) -> Vec<String> {
        Vec::new()
    }
}

#[cfg(test)]
#[path = "tray_tests.rs"]
mod tests;
