use std::io::{BufRead, BufReader};
use std::process::{Child, Stdio};
use std::time::Duration;

use zbus::connection::Builder;

use super::*;

struct Bus {
    child: Child,
    _dir: tempfile::TempDir,
}

impl Drop for Bus {
    fn drop(&mut self) {
        self.child.kill().ok();
        self.child.wait().ok();
    }
}

/// A bus of the test's own, which starts no services.
fn private_bus() -> (Bus, String) {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let config = dir.path().join("bus.conf");
    let listen = format!("unix:path={}/bus", dir.path().display());
    std::fs::write(
        &config,
        format!(
            r#"<busconfig><listen>{listen}</listen><policy context="default">
            <allow user="*"/><allow own="*"/><allow send_destination="*"/>
            <allow receive_sender="*"/></policy></busconfig>"#
        ),
    )
    .unwrap();
    let mut child = std::process::Command::new("dbus-daemon")
        .args(["--nofork", "--print-address=1", "--config-file"])
        .arg(config)
        .env_clear()
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut address = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    (Bus { child, _dir: dir }, address.trim().to_owned())
}

/// The desktop's side: keeps what registers and says it has a host.
struct Watcher(Sender<String>);

#[interface(name = "org.kde.StatusNotifierWatcher")]
impl Watcher {
    fn register_status_notifier_item(&self, service: String) {
        self.0.try_send(service).unwrap();
    }

    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        true
    }
}

async fn desktop(address: &str) -> (Connection, Receiver<String>) {
    let (tx, rx) = async_channel::unbounded();
    let desktop = Builder::address(address)
        .unwrap()
        .serve_at(WATCHER_PATH, Watcher(tx))
        .unwrap()
        .name(WATCHER)
        .unwrap()
        .build()
        .await
        .unwrap();
    (desktop, rx)
}

async fn soon<T>(what: &str, wait: impl Future<Output = T>) -> T {
    let late = async {
        async_io::Timer::after(Duration::from_secs(10)).await;
        panic!("timed out: {what}")
    };
    future::or(wait, late).await
}

async fn proxy(bus: &Connection, item: &str, path: &str, interface: &str) -> Proxy<'static> {
    zbus::proxy::Builder::new(bus)
        .destination(item.to_owned())
        .unwrap()
        .path(path.to_owned())
        .unwrap()
        .interface(interface.to_owned())
        .unwrap()
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .unwrap()
}

/// The icon registers with a watcher that comes late and with the next one,
/// tells clicks with the token that came before them, draws attention while
/// agents need the user, and goes with its owner.
#[test]
fn the_icon_follows_the_desktop_and_tells_clicks() {
    let (_bus, address) = private_bus();
    let (needs, changes) = async_channel::unbounded();
    let (events, told) = async_channel::unbounded();
    let app = std::thread::spawn({
        let address = address.clone();
        move || {
            let connect = async { Builder::address(address.as_str())?.build().await };
            let (id, title) = ("chasm.test".to_owned(), "Chasm (test)".to_owned());
            future::block_on(serve(id, title, 0, changes, &events, connect))
        }
    });
    future::block_on(async {
        // As GNOME without an extension.
        let first = soon("no watcher", told.recv()).await;
        assert_eq!(first, Ok(Event::Hosted(false)));

        let (panel, registered) = desktop(&address).await;
        soon("registering", registered.recv()).await.unwrap();
        assert_eq!(soon("a host", told.recv()).await, Ok(Event::Hosted(true)));
        drop(panel);
        assert_eq!(
            soon("the host going", told.recv()).await,
            Ok(Event::Hosted(false))
        );
        let (panel, registered) = desktop(&address).await;
        let name = soon("registering again", registered.recv()).await.unwrap();
        assert_eq!(
            soon("the next host", told.recv()).await,
            Ok(Event::Hosted(true))
        );

        let item = proxy(&panel, &name, ITEM_PATH, "org.kde.StatusNotifierItem").await;
        let menu = proxy(&panel, &name, MENU_PATH, "com.canonical.dbusmenu").await;
        let status = || async { item.get_property::<String>("Status").await.unwrap() };
        assert_eq!(status().await, "Active");
        let mut changed = item.receive_signal("NewToolTip").await.unwrap();
        needs.send(2).await.unwrap();
        soon("the change", changed.next()).await.unwrap();
        assert_eq!(status().await, "NeedsAttention");

        item.call_method("ProvideXdgActivationToken", &("token",))
            .await
            .unwrap();
        item.call_method("Activate", &(0, 0)).await.unwrap();
        let token = Some("token".to_owned());
        assert_eq!(told.recv().await, Ok(Event::Open(token)));

        let layout = menu
            .call_method("GetLayout", &(0, -1, Vec::<String>::new()))
            .await
            .unwrap();
        assert_eq!(layout.body().signature().to_string(), "(u(ia{sv}av))");
        let shown = format!(
            "{:?}",
            layout.body().deserialize::<zbus::zvariant::Structure>()
        );
        assert!(
            shown.contains("Open Chasm") && shown.contains("Quit"),
            "{shown}"
        );
        for (id, event) in [(OPEN, Event::Open(None)), (QUIT, Event::Quit)] {
            menu.call_method("Event", &(id, "clicked", Value::from(0), 0_u32))
                .await
                .unwrap();
            assert_eq!(told.recv().await, Ok(event));
        }

        drop(needs);
        let bus = fdo::DBusProxy::new(&panel).await.unwrap();
        soon("the icon going", async {
            while bus
                .name_has_owner(name.as_str().try_into().unwrap())
                .await
                .unwrap()
            {
                async_io::Timer::after(Duration::from_millis(10)).await;
            }
        })
        .await;
    });
    app.join().unwrap().unwrap();
}

#[test]
fn the_dot_keeps_the_icon_square_and_leaves_its_far_corner() {
    for (plain, dotted) in pixmaps(false).iter().zip(pixmaps(true)) {
        let (side, _, pixels) = plain;
        assert_eq!((*side, *side), (dotted.0, dotted.1));
        assert_eq!(pixels.len(), (side * side * 4) as usize);
        let at = |x: i32, y: i32| ((y * side + x) * 4) as usize;
        let dot = at(side - side / 5 - 1, side - side / 5 - 1);
        assert_eq!(dotted.2[dot..dot + 4], [255, DOT[0], DOT[1], DOT[2]]);
        let far = at(side / 4, side / 4);
        assert_eq!(dotted.2[far..far + 4], pixels[far..far + 4]);
    }
}
