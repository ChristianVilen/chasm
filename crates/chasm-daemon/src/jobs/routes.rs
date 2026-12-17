//! Reconcile named origins independently of Jobs subscriptions. Withdrawal
//! bars new requests and pending validations. Established streams (including
//! upgrades) can finish against the already verified peer until shutdown.

use super::*;
use chasm_run::listen::{Listener, accepted};
use chasm_url_router::{Route, Router};
use std::net::TcpStream;

impl ListenerKey {
    pub(super) fn target(self) -> std::net::SocketAddr {
        probe::target(self.addr, self.port)
    }

    pub(super) fn live(self) -> bool {
        self.socket != 0 && self.unique()
    }

    fn unique(self) -> bool {
        ListenReader::default().sockets(self.pid).is_some_and(|s| {
            let mut matching = s
                .into_iter()
                .filter(|(_, l)| probe::target(l.addr, l.port) == self.target());
            matching.next()
                == Some((
                    self.socket,
                    Listener {
                        port: self.port,
                        addr: self.addr,
                    },
                ))
                && matching.next().is_none()
        }) && sample::start_us(self.pid) == Some(self.start)
    }

    fn accepted_by_process(self, stream: &TcpStream) -> bool {
        stream.peer_addr().ok() == Some(self.target())
            && sample::start_us(self.pid) == Some(self.start)
            && accepted(self.pid, stream)
    }

    fn owns(self, stream: &TcpStream) -> bool {
        self.accepted_by_process(stream) && self.live()
    }

    pub(super) fn discover(self) -> probe::Answer {
        probe::checked(self.target(), |stream| {
            // Without a socket identity only raw discovery is possible.
            self.accepted_by_process(stream) && self.unique()
        })
    }
}

impl Owners {
    fn active(&self, tree: &WorktreeRef, pid: i32) -> bool {
        let Some(dir) = sample::cwd(pid) else {
            return false;
        };
        !self.prunable.contains(&tree.path)
            && !dir.as_os_str().as_encoded_bytes().ends_with(b" (deleted)")
            && self
                .worktree_of(&dir)
                .is_some_and(|i| self.worktrees[i] == *tree)
            && self
                .worktrees
                .iter()
                .filter(|w| w.path == tree.path)
                .count()
                == 1
    }
}

#[derive(Default)]
pub(crate) enum Service {
    #[default]
    Idle,
    Running(Router),
    Disabled,
}

impl Service {
    fn get(&mut self, start: impl FnOnce() -> std::io::Result<Router>) -> Option<&Router> {
        if matches!(self, Self::Idle) {
            *self = match start() {
                Ok(router) => Self::Running(router),
                Err(e) => {
                    eprintln!("chasmd: named URLs unavailable: {e}");
                    Self::Disabled
                }
            };
        }
        match self {
            Self::Running(router) => Some(router),
            _ => None,
        }
    }
}

pub(super) type Routes = HashMap<(ListenerKey, WorktreeRef, String), Route>;

fn route(key: ListenerKey, tree: &WorktreeRef, project: &str, global: Sender<GlobalMsg>) -> Route {
    let label = Path::new(&tree.path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("local");
    let expected = tree.clone();
    let route = Route::new(
        &format!("{}\0{}", tree.project.0, tree.path),
        label,
        project,
        key.target(),
        move |stream| {
            if !key.owns(stream) {
                return false;
            }
            let (tx, rx) = mpsc::channel();
            global.send(GlobalMsg::RouteOwners(tx)).is_ok()
                && rx
                    .recv_timeout(Duration::from_millis(500))
                    .is_ok_and(|owners| owners.active(&expected, key.pid))
                && sample::start_us(key.pid) == Some(key.start)
        },
    );
    let cwd = sample::cwd(key.pid);
    let service = cwd
        .as_deref()
        .and_then(|path| path.strip_prefix(&tree.path).ok())
        .and_then(Path::file_name)
        .and_then(|s| s.to_str());
    match service {
        Some(name) => route.with_service(name),
        None => route,
    }
}

impl Worker {
    fn select_listener(
        &self,
        found: &[ListenerKey],
        port: u16,
        tree: &WorktreeRef,
        project: &str,
        ambiguous: &HashSet<std::net::SocketAddr>,
    ) -> Option<ListenerKey> {
        found
            .iter()
            .copied()
            .filter(|l| {
                l.port == port
                    && matches!(self.probes.get(l), Some(Probe::Verified))
                    && !ambiguous.contains(&l.target())
            })
            // The address family is part of the origin. A later probe must
            // not displace a still eligible route.
            .min_by_key(|&l| {
                (
                    !self
                        .routes
                        .contains_key(&(l, tree.clone(), project.to_owned())),
                    l,
                )
            })
    }

    pub(super) fn withdraw(&mut self) {
        self.fresh_owners = false;
        self.listeners.clear();
        self.probes.clear();
        self.routes.clear();
        if let Some(shared) = self.shared.upgrade()
            && let Service::Running(router) = &*shared.router.lock().unwrap()
        {
            let _ = router.replace(Vec::new());
        }
        let mut changed = false;
        for port in self
            .latest
            .iter_mut()
            .flat_map(|s| &mut s.jobs)
            .flat_map(|j| &mut j.ports)
        {
            changed |= port.named_url.take().is_some();
        }
        if changed {
            self.publish()
        }
    }

    pub(super) fn reconcile(&mut self, jobs: &mut [Job]) {
        let mut next = HashMap::new();
        let mut ports = Vec::new();
        let mut routes = Vec::new();
        let ambiguous = self.ambiguous_targets();
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        let mut service = shared.router.lock().unwrap();
        if self.fresh_owners {
            for job in jobs.iter_mut() {
                let Some(tree) = job.worktree.as_ref() else {
                    continue;
                };
                let Some(project) = self.owners.projects.get(&tree.project) else {
                    continue;
                };
                let Some(found) = self.listeners.get(&(job.pid, job.start_us)) else {
                    continue;
                };
                for port in &mut job.ports {
                    if port.web != Some(true) {
                        continue;
                    }
                    let Some(key) =
                        self.select_listener(found, port.port, tree, project, &ambiguous)
                    else {
                        continue;
                    };
                    if !self.owners.active(tree, key.pid) {
                        continue;
                    }
                    let Some(router) = service.get(|| {
                        let root = shared
                            .paths
                            .state_dir()
                            .parent()
                            .ok_or(std::io::ErrorKind::InvalidInput)?;
                        Router::start(
                            shared.paths.channel.as_str(),
                            &root.join("url-claims.sqlite"),
                        )
                    }) else {
                        continue;
                    };
                    if key.port == router.port() {
                        continue;
                    }
                    let id = (key, tree.clone(), project.clone());
                    let route = self
                        .routes
                        .remove(&id)
                        .unwrap_or_else(|| route(key, tree, project, self.global.clone()));
                    ports.push(port);
                    routes.push(route.clone());
                    next.insert(id, route);
                }
            }
        }
        if let Service::Running(router) = &*service
            && let Ok(urls) = router.replace(routes)
        {
            for (port, url) in ports.into_iter().zip(urls) {
                port.named_url = Some(url);
            }
            self.routes = next;
        } else {
            self.routes.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_ipv4_verification_keeps_the_ipv6_origin() {
        let (global, _) = mpsc::channel();
        let (me, _) = mpsc::channel();
        let mut w = Worker::new(Weak::new(), global, me);
        let tree = WorktreeRef {
            project: ProjectId("web".into()),
            path: "/web/main".into(),
        };
        let v6 = ListenerKey {
            pid: 1,
            start: 1,
            socket: 1,
            addr: IpAddr::from(std::net::Ipv6Addr::LOCALHOST),
            port: 8080,
        };
        let v4 = ListenerKey {
            addr: IpAddr::from([127, 0, 0, 1]),
            socket: 2,
            ..v6
        };
        let select =
            |w: &Worker, ambiguous| w.select_listener(&[v4, v6], 8080, &tree, "web", &ambiguous);
        w.probes.insert(v6, Probe::Verified);
        assert_eq!(select(&w, HashSet::new()), Some(v6));
        w.routes.insert(
            (v6, tree.clone(), "web".into()),
            route(v6, &tree, "web", w.global.clone()),
        );
        w.probes.insert(v4, Probe::Verified);
        assert_eq!(select(&w, HashSet::new()), Some(v6));
        assert_eq!(select(&w, HashSet::from([v6.target()])), Some(v4));
    }

    #[test]
    fn unavailable_router_stays_disabled() {
        let mut service = Service::default();
        assert!(
            service
                .get(|| Err(std::io::ErrorKind::AddrInUse.into()))
                .is_none()
        );
        assert!(service.get(|| panic!("retried disabled service")).is_none());
    }
}
