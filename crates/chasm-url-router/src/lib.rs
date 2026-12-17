//! Daemon-owned HTTP origins for discovered loopback services.

use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream},
    sync::{Arc, RwLock},
    thread,
    time::Duration,
};
use tokio::{runtime, sync::oneshot};

mod proxy;

#[derive(Clone)]
pub struct Route {
    name: String,
    checkout_id: String,
    target: SocketAddr,
    validate: Arc<dyn Fn(&TcpStream) -> bool + Send + Sync>,
}

impl Route {
    /// The validator must only inspect the connected socket and ownership
    /// metadata. It runs on a blocking worker before the HTTP handshake.
    /// It must return promptly. A timeout cannot stop synchronous work.
    pub fn new(
        checkout_id: &str,
        worktree: &str,
        project: &str,
        target: SocketAddr,
        validate: impl Fn(&TcpStream) -> bool + Send + Sync + 'static,
    ) -> Self {
        let name = format!("p{}.{}.{}", target.port(), label(worktree), label(project));
        Self {
            name,
            checkout_id: checkout_id.into(),
            target,
            validate: Arc::new(validate),
        }
    }
}

fn label(raw: &str) -> String {
    let mut result = String::new();
    for word in raw
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
    {
        if !result.is_empty() {
            result.push('-');
        }
        result.extend(
            word.bytes()
                .take(40 - result.len())
                .map(|b| b.to_ascii_lowercase() as char),
        );
        if result.len() >= 39 {
            break;
        }
    }
    if result.is_empty() {
        result.push_str("local");
    }
    result
}

type Routes = Arc<RwLock<HashMap<String, Route>>>;

/// Owns the listener and all active connections. Dropping it stops both.
pub struct Router {
    channel: Sha256,
    port: u16,
    routes: Routes,
    stop: Option<oneshot::Sender<()>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Router {
    pub fn start(channel: &str) -> io::Result<Self> {
        let channel = Sha256::new()
            .chain_update((channel.len() as u64).to_be_bytes())
            .chain_update(channel);
        let hash = channel.clone().finalize();
        let base = 20000 + u16::from_be_bytes([hash[0], hash[1]]) % 20000;
        let listeners = (base..base + 64)
            .find_map(|port| {
                let v4 = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).ok()?;
                let v6 = TcpListener::bind((Ipv6Addr::LOCALHOST, port)).ok()?;
                Some([v4, v6])
            })
            .ok_or(io::ErrorKind::AddrInUse)?;
        let port = listeners[0].local_addr()?.port();
        let runtime = runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(8)
            .build()?;
        let listeners = {
            let _guard = runtime.enter();
            listeners
                .into_iter()
                .map(|listener| {
                    listener.set_nonblocking(true)?;
                    tokio::net::TcpListener::from_std(listener)
                })
                .collect::<io::Result<Vec<_>>>()?
        };
        let routes = Routes::default();
        let (stop, shutdown) = oneshot::channel();
        let table = routes.clone();
        let worker = thread::Builder::new()
            .name("url-router".into())
            .spawn(move || {
                for listener in listeners {
                    runtime.spawn(proxy::serve(listener, table.clone()));
                }
                let _ = runtime.block_on(shutdown);
                runtime.shutdown_timeout(Duration::from_secs(1));
            })?;
        Ok(Self {
            channel,
            port,
            routes,
            stop: Some(stop),
            worker: Some(worker),
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    fn authority(&self, route: &Route) -> String {
        let digest = self
            .channel
            .clone()
            .chain_update([u8::from(route.target.is_ipv6())])
            .chain_update(&route.checkout_id)
            .finalize();
        let hex = format!("{digest:x}");
        format!(
            "{}-{}.chasm.localhost:{}",
            route.name,
            &hex[..20],
            self.port
        )
    }

    pub fn url(&self, route: &Route) -> String {
        format!("http://{}", self.authority(route))
    }

    /// Publish an entire snapshot. Clone unchanged routes to preserve
    /// in-flight ownership checks. An invalid snapshot clears all routes.
    pub fn replace(&self, routes: Vec<Route>) -> io::Result<()> {
        let mut next = HashMap::new();
        for route in routes {
            let port = route.target.port();
            if route.checkout_id.is_empty()
                || port == 0
                || port == self.port
                || (route.target != SocketAddr::from((Ipv4Addr::LOCALHOST, port))
                    && route.target != SocketAddr::from((Ipv6Addr::LOCALHOST, port)))
                || next.insert(self.authority(&route), route).is_some()
            {
                self.routes.write().unwrap().clear();
                return Err(io::ErrorKind::InvalidInput.into());
            }
        }
        *self.routes.write().unwrap() = next;
        Ok(())
    }
}

impl Drop for Router {
    fn drop(&mut self) {
        self.stop.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
