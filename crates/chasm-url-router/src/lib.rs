//! Daemon-owned HTTP origins for discovered loopback services.

use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream},
    path::Path,
    sync::{Arc, Mutex, RwLock},
    thread,
    time::Duration,
};
use tokio::{runtime, sync::oneshot};

mod names;
mod proxy;

#[derive(Clone)]
pub struct Route {
    name: String,
    service: Option<String>,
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
        let name = format!("{}.{}", label(worktree), label(project));
        Self {
            name,
            service: None,
            checkout_id: checkout_id.into(),
            target,
            validate: Arc::new(validate),
        }
    }

    /// A working directory label for distinguishing several web services.
    pub fn with_service(mut self, service: &str) -> Self {
        self.service = Some(label(service));
        self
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
    names: Box<Mutex<names::Names>>,
    port: u16,
    routes: Routes,
    stop: Option<oneshot::Sender<()>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Router {
    /// Channels sharing a browser must share the same registry file.
    pub fn start(channel: &str, registry: &Path) -> io::Result<Self> {
        let names = Box::new(Mutex::new(names::Names::open(channel, registry)?));
        let channel = Sha256::new()
            .chain_update((channel.len() as u64).to_be_bytes())
            .chain_update(channel);
        let hash = channel.finalize();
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
            names,
            port,
            routes,
            stop: Some(stop),
            worker: Some(worker),
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Publish an entire snapshot and return the advertised URLs in input
    /// order. An invalid snapshot clears all routes.
    pub fn replace(&self, routes: Vec<Route>) -> io::Result<Vec<String>> {
        let mut next = HashMap::new();
        let result = self.prepare(&routes, &mut next);
        if result.is_err() {
            next.clear();
        }
        *self.routes.write().unwrap() = next;
        result
    }

    fn prepare(
        &self,
        routes: &[Route],
        next: &mut HashMap<String, Route>,
    ) -> io::Result<Vec<String>> {
        let mut counts = HashMap::new();
        for route in routes {
            *counts.entry(&route.checkout_id).or_insert(0) += 1;
        }
        let mut names = self.names.lock().unwrap();
        let mut urls = Vec::with_capacity(routes.len());
        for route in routes {
            let port = route.target.port();
            if route.checkout_id.is_empty()
                || port == 0
                || port == self.port
                || (route.target != SocketAddr::from((Ipv4Addr::LOCALHOST, port))
                    && route.target != SocketAddr::from((Ipv6Addr::LOCALHOST, port)))
            {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            let host = names.host(route)?;
            // Keep the first URL live when a second service appears.
            for name in std::iter::once(&host.name).chain(&host.alias) {
                let authority = format!("{name}.localhost:{}", self.port);
                if next.insert(authority, route.clone()).is_some() {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
            }
            let advertised = host
                .alias
                .filter(|_| counts[&route.checkout_id] > 1)
                .unwrap_or(host.name);
            urls.push(format!("http://{advertised}.localhost:{}", self.port));
        }
        Ok(urls)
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
