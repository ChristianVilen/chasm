//! A browser keeps cookies after a listener exits, even across proxy ports.
//! Keep hostname claims across restarts and share them between channels.
use super::{Digest, Route, Sha256};
use rusqlite::{Connection, OptionalExtension};
use std::{collections::HashMap, io, path::Path};

#[derive(Clone)]
pub(super) struct Host {
    pub name: String,
    pub alias: Option<String>,
}

pub(super) struct Names {
    db: Connection,
    channel: Sha256,
    cache: HashMap<[u8; 32], Host>,
}

impl Names {
    pub fn open(channel: &str, path: &Path) -> io::Result<Self> {
        let db = Connection::open(path).map_err(io::Error::other)?;
        db.busy_timeout(std::time::Duration::from_millis(250))
            .map_err(io::Error::other)?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS claims (
            slot BLOB PRIMARY KEY, owner BLOB NOT NULL
        ) WITHOUT ROWID",
        )
        .map_err(io::Error::other)?;
        Ok(Self {
            db,
            channel: Sha256::new().chain_update(channel).chain_update([0]),
            cache: HashMap::new(),
        })
    }

    pub fn host(&mut self, route: &Route) -> io::Result<Host> {
        let checkout = self
            .channel
            .clone()
            .chain_update(&route.checkout_id)
            .finalize();
        let listener: [u8; 32] = Sha256::new()
            .chain_update(checkout)
            .chain_update([u8::from(route.target.is_ipv6())])
            .chain_update(route.target.port().to_be_bytes())
            .chain_update(&route.name)
            .chain_update([0])
            .chain_update(route.service.as_deref().unwrap_or_default())
            .finalize()
            .into();
        if let Some(host) = self.cache.get(&listener) {
            return Ok(host.clone());
        }
        let host = self
            .assign(route, &checkout, &listener)
            .map_err(io::Error::other)?;
        // Ephemeral test servers can cycle through thousands of ports.
        if self.cache.len() >= 4096 {
            self.cache.clear();
        }
        self.cache.insert(listener, host.clone());
        Ok(host)
    }

    fn assign(&self, route: &Route, checkout: &[u8], listener: &[u8]) -> rusqlite::Result<Host> {
        let mut base = route.name.clone();
        if !self.claim("checkout", &base, checkout)? {
            let (tree, project) = base.split_once('.').unwrap();
            let mut n = 2;
            loop {
                let candidate = format!("{tree}-{n}.{project}");
                if self.claim("checkout", &candidate, checkout)? {
                    base = candidate;
                    break;
                }
                n += 1;
            }
        }
        let primary = self.claim("service", &base, listener)?;
        if let Some(service) = &route.service {
            let name = format!("{service}.{base}");
            if self.claim("service", &name, listener)? {
                return Ok(if primary {
                    Host {
                        name: base,
                        alias: Some(name),
                    }
                } else {
                    Host { name, alias: None }
                });
            }
        }
        if primary {
            return Ok(Host {
                name: base,
                alias: None,
            });
        }
        let port = route.target.port();
        let mut name = format!("p{port}.{base}");
        let mut n = 2;
        while !self.claim("service", &name, listener)? {
            name = format!("p{port}-{n}.{base}");
            n += 1;
        }
        Ok(Host { name, alias: None })
    }

    // Neither checkout paths nor their human-readable labels need to be on disk.
    fn claim(&self, kind: &str, name: &str, owner: &[u8]) -> rusqlite::Result<bool> {
        let slot = Sha256::new()
            .chain_update(kind)
            .chain_update([0])
            .chain_update(name)
            .finalize();
        let lookup = || {
            self.db
                .query_row(
                    "SELECT owner = ?2 FROM claims WHERE slot = ?1",
                    (&slot[..], owner),
                    |row| row.get(0),
                )
                .optional()
        };
        if let Some(mine) = lookup()? {
            return Ok(mine);
        }
        let inserted = self.db.execute(
            "INSERT OR IGNORE INTO claims VALUES (?1, ?2)",
            (&slot[..], owner),
        )?;
        Ok(inserted == 1 || lookup()? == Some(true))
    }
}
