//! Files that go from this machine to a server, so that a prompt sent there
//! can name them: chasmd refuses one whose attachment isn't in its own
//! store.

use std::io;
use std::sync::Arc;

use chasm_client::bridge::MAX_ATTACHMENT_BYTES;
use chasm_client::ssh::SshError;
use chasm_core::channel::ChannelPaths;
use chasm_model::Attachment;
use gpui::App;

use crate::hosts::{HostId, HostRegistry, HostStatus};
use crate::remote_ports::Forwards;

/// Where a server takes the files that a prompt to it names.
#[derive(Clone)]
pub struct ServerStore {
    server: String,
    /// `None` while the user has the server disconnected.
    forwards: Option<Arc<dyn Forwards>>,
}

impl ServerStore {
    /// That of `host`; `None` for this machine.
    pub fn of(host: &HostId, cx: &App) -> Option<Self> {
        if host.is_local() {
            return None;
        }
        let entry = HostRegistry::try_global(cx).and_then(|r| {
            let entry = r.read(cx).entry(host)?;
            let away = matches!(entry.status(cx), HostStatus::ExplicitlyDisconnected);
            Some(Self {
                server: entry.display_name().to_owned(),
                forwards: entry.forwards().filter(|_| !away),
            })
        });
        Some(entry.unwrap_or_else(|| Self {
            server: "the server".into(),
            forwards: None,
        }))
    }

    pub fn server(&self) -> &str {
        &self.server
    }

    /// Puts the file of `attachment`, which this machine's store has, in
    /// the server's. `what` names it in the reason it didn't get there.
    /// Blocks until it is there.
    pub fn put(
        &self,
        paths: &ChannelPaths,
        attachment: &Attachment,
        what: &str,
    ) -> Result<(), String> {
        let server = &self.server;
        let Some(blob) = attachment.blob() else {
            return Err(format!("only images can go to {server}"));
        };
        let forwards = self.forwards()?;
        let bytes = std::fs::read(chasm_core::attachments::path(paths, blob.as_str()))
            .map_err(|e| format!("cannot read {what}: {e}"))?;
        if bytes.len() > MAX_ATTACHMENT_BYTES {
            let most = MAX_ATTACHMENT_BYTES >> 20;
            return Err(format!("{what} is over {most} MB, the most {server} takes"));
        }
        forwards.put_attachment(&bytes).map_err(|e| match e {
            SshError::Outdated => format!(
                "Chasm on {server} is too old to take {what}. Update it there and try again."
            ),
            e => format!("{what} didn't reach {server}: {}", self.reason(&e)),
        })
    }

    /// Puts the picture `bytes`, which an agent on the server asked for,
    /// where its `chasm browser` takes it. Returns its name there, or what
    /// to tell the agent.
    pub fn put_picture(&self, bytes: &[u8]) -> Result<String, String> {
        if bytes.len() > MAX_ATTACHMENT_BYTES {
            return Err("The screenshot is too large to send to this server.".into());
        }
        (self.forwards()?.put_picture(bytes)).map_err(|e| match e {
            SshError::Outdated => "Chasm on this server is too old to take a screenshot. Ask the \
                                   user to update it there, or read the page with `chasm browser \
                                   snapshot`."
                .to_owned(),
            e => format!("The screenshot didn't reach this server: {e}."),
        })?;
        Ok(chasm_core::attachments::id_of(bytes))
    }

    fn forwards(&self) -> Result<&Arc<dyn Forwards>, String> {
        (self.forwards.as_ref()).ok_or_else(|| format!("{} is disconnected", self.server))
    }

    /// `error` in a few words; the log has all of it.
    fn reason(&self, error: &SshError) -> String {
        eprintln!("chasm-app: file to {}: {error}", self.server);
        match error {
            SshError::Io(e) if e.kind() == io::ErrorKind::TimedOut => "it took too long".into(),
            // What the server itself answered.
            SshError::Io(e) if e.kind() == io::ErrorKind::Other => e.to_string(),
            SshError::Io(_) => "the server can't be reached".into(),
            e => e.to_string(),
        }
    }
}
