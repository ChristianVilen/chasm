use std::io::{BufRead, BufReader};
use std::process::{Child, Stdio};
use zbus::{connection::Builder, zvariant::OwnedValue};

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

// No service directories, activation or inherited bus address.
fn private_bus() -> (Bus, String) {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let config = dir.path().join("bus.conf");
    std::fs::write(
        &config,
        format!(
            r#"<busconfig>
        <listen>unix:path={}/bus</listen>
        <policy context="default">
          <allow user="*"/><allow own="*"/><allow send_destination="*"/>
          <allow receive_sender="*"/>
        </policy>
    </busconfig>"#,
            dir.path().display()
        ),
    )
    .unwrap();
    let mut bus = Bus {
        child: std::process::Command::new("dbus-daemon")
            .args(["--nofork", "--print-address=1", "--config-file"])
            .arg(config)
            .env_clear()
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
        _dir: dir,
    };
    let address = BufReader::new(bus.child.stdout.take().unwrap())
        .lines()
        .next()
        .unwrap()
        .unwrap();
    assert!(address.starts_with("unix:"));
    (bus, address)
}

struct Fake {
    posts: Sender<(u32, String)>,
    next: u32,
    cancel: Option<Sender<Command>>,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Fake {
    fn get_capabilities(&mut self) -> Vec<&str> {
        self.cancel.take();
        vec!["body", "actions"]
    }

    #[allow(clippy::too_many_arguments)]
    fn notify(
        &mut self,
        app: &str,
        prior: u32,
        icon: &str,
        summary: &str,
        body: &str,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        timeout: i32,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> zbus::fdo::Result<u32> {
        assert_eq!(
            (app, summary, timeout),
            ("Chasm", "Fix the login redirect", -1)
        );
        if body == "chasm · fix-login\nFinished" {
            return Err(zbus::fdo::Error::AccessDenied("denied".into()));
        }
        assert_eq!(body, "chasm · fix-login\nWhich branch?");
        assert_eq!(actions, ["default", "Open"]);
        assert_eq!(hints.len(), 2);
        assert_eq!(<&str>::try_from(&hints["desktop-entry"]).unwrap(), icon);
        assert!(["fi.zendit.chasm.a", "fi.zendit.chasm.b"].contains(&icon));
        assert!(bool::try_from(&hints["suppress-sound"]).unwrap());
        self.posts
            .try_send((prior, header.sender().unwrap().to_string()))
            .unwrap();
        self.next += 1;
        Ok(self.next)
    }

    fn close_notification(&self, id: u32) {
        assert_eq!(id, 4);
    }
}

fn content(body: &str) -> Content {
    Content {
        title: "Fix the login redirect".into(),
        subtitle: "chasm · fix-login".into(),
        body: body.into(),
        thread: "project:p".into(),
    }
}

#[test]
fn texts_follow_the_servers_capabilities() {
    let shown = content("Run `a && b` <now>");
    assert_eq!(
        texts(&shown, true, false),
        (
            "Fix the login redirect".to_owned(),
            "chasm · fix-login\nRun `a && b` <now>".to_owned()
        )
    );
    assert_eq!(
        texts(&shown, true, true).1,
        "chasm · fix-login\nRun `a &amp;&amp; b` &lt;now&gt;"
    );
    assert_eq!(
        texts(&shown, false, false),
        ("Fix the login redirect".to_owned(), String::new())
    );
    assert_eq!(
        texts(&Content::default(), true, false),
        ("Chasm".to_owned(), String::new())
    );
}

#[test]
fn opting_out_during_capabilities_cancels_the_post() {
    let (_bus, address) = private_bus();
    future::block_on(async {
        let (posts, received) = async_channel::unbounded();
        let (tx, rx) = async_channel::bounded(1);
        tx.send(Command::Post("a".into(), content("Which branch?")))
            .await
            .unwrap();
        let _server = Builder::address(address.as_str())
            .unwrap()
            .serve_at(
                PATH,
                Fake {
                    posts,
                    next: 0,
                    cancel: Some(tx),
                },
            )
            .unwrap()
            .name(SERVICE)
            .unwrap()
            .build()
            .await
            .unwrap();
        run(rx, async_channel::unbounded().0, async || {
            Builder::address(address.as_str())?.build().await
        })
        .await;
        assert!(received.is_empty());
    });
}

#[test]
fn the_desktop_entry_is_the_posting_channels() {
    assert_eq!(desktop_entry("chasm:v1:stable:s"), "fi.zendit.chasm");
    assert_eq!(desktop_entry("chasm:v1:dev-x:s"), "fi.zendit.chasm.dev-x");
    assert_eq!(desktop_entry("other"), "fi.zendit.chasm");
}

#[test]
fn failed_worker_does_not_stay_cached() {
    let system = System::default();
    let (tx, rx) = async_channel::bounded(1);
    drop(rx);
    system.worker.replace(Some(tx));
    system.post("a", &Content::default());
    assert!(system.worker.borrow().is_none());
}

#[test]
fn desktop_replaces_by_tag_and_routes_only_live_clicks() {
    let (_bus, address) = private_bus();
    future::block_on(future::or(
        async {
            let connect = async || Builder::address(address.as_str())?.build().await;
            let mut desktop = Desktop::new(connect().await.unwrap()).await.unwrap();
            let post = |tag: &str| Command::Post(tag.into(), content("Which branch?"));
            let a = "chasm:v1:a:one";
            let b = "chasm:v1:b:one";
            let (tx, rx) = async_channel::bounded(8);
            assert!(desktop.send(post(a), &rx).await.is_err(), "missing service");
            let (posts, received) = async_channel::unbounded();
            let server = Builder::address(address.as_str())
                .unwrap()
                .serve_at(
                    PATH,
                    Fake {
                        posts,
                        next: 1,
                        cancel: None,
                    },
                )
                .unwrap()
                .name(SERVICE)
                .unwrap()
                .build()
                .await
                .unwrap();
            let (clicks, clicked) = async_channel::unbounded();
            let exercise = async {
                for (tag, replace) in [(a, 0), (a, 2), (b, 0), ("chasm:v1:a:two", 0)] {
                    tx.send(post(tag)).await.unwrap();
                    assert_eq!(received.recv().await.unwrap().0, replace);
                    if tag == a && replace == 0 {
                        tx.send(Command::Post(b.into(), content("Finished")))
                            .await
                            .unwrap();
                    }
                }
                tx.send(Command::Dismiss(b.into())).await.unwrap();
                tx.send(post("chasm:v1:a:three")).await.unwrap();
                let (_, sender) = received.recv().await.unwrap();
                let emit = async |member: &str, id: u32, value: &str| {
                    server
                        .emit_signal(Some(sender.as_str()), PATH, SERVICE, member, &(id, value))
                        .await
                        .unwrap();
                };
                for id in [2, 4, 99] {
                    emit("ActionInvoked", id, "default").await;
                }
                server
                    .emit_signal(
                        Some(sender.as_str()),
                        PATH,
                        SERVICE,
                        "NotificationClosed",
                        &(5u32, 2u32),
                    )
                    .await
                    .unwrap();
                emit("ActionInvoked", 5, "default").await;
                emit("ActionInvoked", 3, "other").await;
                emit("ActivationToken", 3, "token").await;
                emit("ActionInvoked", 3, "default").await;
                assert_eq!(
                    clicked.recv().await.unwrap(),
                    (a.to_string(), Some("token".into()))
                );
                for n in 0..257 {
                    tx.send(post(&format!("chasm:v1:a:more-{n}")))
                        .await
                        .unwrap();
                    received.recv().await.unwrap();
                }
                tx.send(post(a)).await.unwrap();
                assert_eq!(received.recv().await.unwrap().0, 3);
                drop(tx);
            };
            future::zip(run(rx, clicks, connect), exercise).await;
        },
        async {
            async_io::Timer::after(Duration::from_secs(10)).await;
            panic!("fake service timed out")
        },
    ));
}

#[test]
fn a_bus_without_a_notification_server_serves_none() {
    let (_bus, address) = private_bus();
    let connect = async || Builder::address(address.as_str())?.build().await;
    future::block_on(async {
        assert!(!served(connect).await);
        let _server = Builder::address(address.as_str())
            .unwrap()
            .serve_at(
                PATH,
                Fake {
                    posts: async_channel::unbounded().0,
                    next: 0,
                    cancel: None,
                },
            )
            .unwrap()
            .name(SERVICE)
            .unwrap()
            .build()
            .await
            .unwrap();
        assert!(served(connect).await);
    });
    assert!(!future::block_on(served(async || {
        Err(zbus::Error::Address("none".into()))
    })));
}
