//! One-time offer to turn on notification banners: state machine,
//! persistence in the channel's data directory, and dev-control hooks.

use std::io;
use std::path::{Path, PathBuf};

use chasm_model::SessionId;
use chasm_protocol::AttentionReason;
use chasm_ui::notify::Status;
use serde::{Deserialize, Serialize};

use crate::chat::banner_offer::{Offer, OfferCause};
use crate::hosts::{HostId, ServerId};

/// Persisted offer state in the channel's data directory.
pub(super) const OFFER_FILE: &str = "app-banner-offer.json";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum StoredOffer {
    Offered {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host: Option<String>,
        session: SessionId,
        cause: StoredCause,
    },
    Retired {},
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum StoredCause {
    Finished {},
    NeededYou {},
    Waited {
        since_ms: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        waited_ms: Option<u64>,
    },
}

impl From<&OfferCause> for StoredCause {
    fn from(cause: &OfferCause) -> Self {
        match cause {
            OfferCause::Finished => Self::Finished {},
            OfferCause::NeededYou => Self::NeededYou {},
            OfferCause::Waited {
                since_ms,
                waited_ms,
            } => Self::Waited {
                since_ms: *since_ms,
                waited_ms: *waited_ms,
            },
        }
    }
}

impl From<StoredCause> for OfferCause {
    fn from(cause: StoredCause) -> Self {
        match cause {
            StoredCause::Finished {} => Self::Finished,
            StoredCause::NeededYou {} => Self::NeededYou,
            StoredCause::Waited {
                since_ms,
                waited_ms,
            } => Self::Waited {
                since_ms,
                waited_ms,
            },
        }
    }
}

fn encode_host(host: &HostId) -> Option<String> {
    match host {
        HostId::Local => None,
        HostId::Remote(id) => Some(id.as_str().to_owned()),
    }
}

fn decode_host(raw: Option<String>) -> Option<HostId> {
    match raw {
        None => Some(HostId::Local),
        Some(id) => ServerId::parse(&id).ok().map(HostId::Remote),
    }
}

/// Whether `status` allows "Turn on" to actually enable banners.
/// `Unavailable` and `Denied` (including authorized with alerts off) are
/// excluded, and `None` waits until the first permission read finishes.
pub(super) fn status_allows_offer(status: Option<Status>) -> bool {
    matches!(
        status,
        Some(Status::NotDetermined | Status::Authorized { alerts: true, .. })
    )
}

/// Whether `reason` represents an open request waiting on the user's answer.
pub(super) fn is_waiting_reason(reason: &AttentionReason) -> bool {
    matches!(
        reason,
        AttentionReason::Approval { .. }
            | AttentionReason::Question {}
            | AttentionReason::Secret {}
            | AttentionReason::UnsupportedRequest { .. }
    )
}

/// Classifies an away alert's reason for the offer card's sentence.
pub(super) fn cause_of(reason: &AttentionReason, cause_ms: i64, now_ms: i64) -> OfferCause {
    match reason {
        AttentionReason::TurnCompleted {} => OfferCause::Finished,
        r if is_waiting_reason(r) => OfferCause::Waited {
            since_ms: if cause_ms > 0 { cause_ms } else { now_ms },
            waited_ms: None,
        },
        _ => OfferCause::NeededYou,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Candidate {
    pub host: HostId,
    pub session: SessionId,
    pub cause: OfferCause,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Committed {
    pub host: HostId,
    pub session: SessionId,
    pub cause: OfferCause,
    pub asking: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum OfferState {
    Idle { candidates: Vec<Candidate> },
    Offered(Committed),
    Retired,
}

pub(super) struct OfferTracker {
    data_dir: PathBuf,
    state: OfferState,
}

impl OfferTracker {
    /// Loads the channel's offer state. Existing users who already have
    /// banners enabled are retired so turning them off later doesn't prompt.
    pub(super) fn load(data_dir: PathBuf, banners_enabled: bool) -> Self {
        let tracker = if banners_enabled {
            Self {
                data_dir,
                state: OfferState::Retired,
            }
        } else {
            let state = read_state(&data_dir);
            Self { data_dir, state }
        };
        if banners_enabled && !tracker.file_path().exists() {
            tracker.persist();
        }
        tracker
    }

    fn file_path(&self) -> PathBuf {
        self.data_dir.join(OFFER_FILE)
    }

    pub(super) fn state(&self) -> &OfferState {
        &self.state
    }

    /// Records an agent that finished or needed the user while no Chasm
    /// window was active.
    pub(super) fn note_away_alert(&mut self, host: HostId, session: SessionId, cause: OfferCause) {
        let OfferState::Idle { candidates } = &mut self.state else {
            return;
        };
        if let Some(existing) = candidates
            .iter_mut()
            .find(|c| c.host == host && c.session == session)
        {
            existing.cause = cause;
        } else {
            candidates.push(Candidate {
                host,
                session,
                cause,
            });
        }
    }

    /// Drops waiting candidates for a server the registry removed.
    pub(super) fn unfollow_host(&mut self, host: &HostId) {
        if let OfferState::Idle { candidates } = &mut self.state {
            candidates.retain(|c| &c.host != host);
        }
    }

    /// Commits the offer to the first open chat in `open_chats` that has a
    /// waiting candidate, discarding all other candidates and persisting the
    /// committed offer. Returns `true` if a candidate was committed.
    pub(super) fn try_commit(
        &mut self,
        open_chats: &[(HostId, SessionId)],
        still_valid: impl Fn(&HostId, SessionId) -> bool,
    ) -> bool {
        let OfferState::Idle { candidates } = &mut self.state else {
            return false;
        };
        candidates.retain(|c| still_valid(&c.host, c.session));
        let matched = open_chats.iter().find_map(|(host, session)| {
            let pos = candidates
                .iter()
                .position(|c| &c.host == host && c.session == *session)?;
            Some(candidates.remove(pos))
        });
        let Some(chosen) = matched else {
            return false;
        };
        self.state = OfferState::Offered(Committed {
            host: chosen.host,
            session: chosen.session,
            cause: chosen.cause,
            asking: false,
        });
        self.persist();
        true
    }

    /// Fixes the wait duration of a committed `Waited` offer once its
    /// request has been answered. Returns `true` if it changed.
    pub(super) fn freeze_wait(&mut self, host: &HostId, session: SessionId, waited: u64) -> bool {
        let OfferState::Offered(committed) = &mut self.state else {
            return false;
        };
        if &committed.host != host || committed.session != session {
            return false;
        }
        let OfferCause::Waited { waited_ms, .. } = &mut committed.cause else {
            return false;
        };
        if waited_ms.is_some() {
            return false;
        }
        *waited_ms = Some(waited);
        self.persist();
        true
    }

    /// Marks the committed offer as waiting on macOS's permission prompt.
    pub(super) fn set_asking(&mut self, asking: bool) -> bool {
        let OfferState::Offered(committed) = &mut self.state else {
            return false;
        };
        if committed.asking == asking {
            return false;
        }
        committed.asking = asking;
        true
    }

    pub(super) fn is_asking(&self) -> bool {
        matches!(&self.state, OfferState::Offered(c) if c.asking)
    }

    /// Retires the offer permanently, persisting the decision.
    pub(super) fn retire(&mut self) -> bool {
        if self.state == OfferState::Retired {
            return false;
        }
        self.state = OfferState::Retired;
        self.persist();
        true
    }

    /// Directly commits a synthetic offer (for dev control demos).
    pub(super) fn force_offer(&mut self, host: HostId, session: SessionId, cause: OfferCause) {
        self.state = OfferState::Offered(Committed {
            host,
            session,
            cause,
            asking: false,
        });
        self.persist();
    }

    /// Resets the offer back to `Idle` and removes the persisted file (for
    /// dev control demos).
    pub(super) fn reset(&mut self) {
        self.state = OfferState::Idle {
            candidates: Vec::new(),
        };
        let _ = std::fs::remove_file(self.file_path());
    }

    /// The offer to expose to chats right now.
    pub(super) fn visible_offer(&self, enabled: bool, status: Option<Status>) -> Option<Offer> {
        let OfferState::Offered(committed) = &self.state else {
            return None;
        };
        if committed.asking {
            return Some(Offer {
                host: committed.host.clone(),
                session: committed.session,
                cause: committed.cause.clone(),
                asking: true,
            });
        }
        if !cfg!(unix) || enabled || !status_allows_offer(status) {
            return None;
        }
        Some(Offer {
            host: committed.host.clone(),
            session: committed.session,
            cause: committed.cause.clone(),
            asking: false,
        })
    }

    fn persist(&self) {
        let stored = match &self.state {
            OfferState::Idle { .. } => return,
            OfferState::Offered(c) => StoredOffer::Offered {
                host: encode_host(&c.host),
                session: c.session,
                cause: StoredCause::from(&c.cause),
            },
            OfferState::Retired => StoredOffer::Retired {},
        };
        let bytes = match serde_json::to_vec(&stored) {
            Ok(bytes) => bytes,
            Err(err) => {
                eprintln!("chasm-app: can't encode banner offer state: {err}");
                return;
            }
        };
        if let Err(err) = std::fs::create_dir_all(&self.data_dir)
            .and_then(|()| chasm_run::session_dir::write_atomic(&self.data_dir, OFFER_FILE, &bytes))
        {
            eprintln!(
                "chasm-app: can't store banner offer in {}: {err}",
                self.file_path().display()
            );
        }
    }
}

fn read_state(dir: &Path) -> OfferState {
    let path = dir.join(OFFER_FILE);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return OfferState::Idle {
                candidates: Vec::new(),
            };
        }
        Err(err) => {
            eprintln!("chasm-app: read {}: {err}", path.display());
            return OfferState::Idle {
                candidates: Vec::new(),
            };
        }
    };
    match serde_json::from_slice::<StoredOffer>(&bytes) {
        Ok(StoredOffer::Offered {
            host,
            session,
            cause,
        }) => match decode_host(host) {
            Some(host) => OfferState::Offered(Committed {
                host,
                session,
                cause: cause.into(),
                asking: false,
            }),
            None => OfferState::Retired,
        },
        Ok(StoredOffer::Retired {}) => OfferState::Retired,
        Err(err) => {
            eprintln!("chasm-app: {} can't be read: {err}", path.display());
            OfferState::Retired
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sid(n: u8) -> SessionId {
        format!("01JEB6Q8Z3M4N5P6Q7R8S9T0V{}", (b'0' + n) as char)
            .parse()
            .unwrap()
    }

    #[test]
    fn offered_once_and_ignored_survives_restart_with_frozen_wait() {
        let dir = tempfile::tempdir().unwrap();
        let mut tracker = OfferTracker::load(dir.path().to_path_buf(), false);
        assert_eq!(*tracker.state(), OfferState::Idle { candidates: vec![] });

        // Two agents alert while away.
        tracker.note_away_alert(HostId::Local, sid(1), OfferCause::Finished);
        tracker.note_away_alert(
            HostId::Local,
            sid(2),
            OfferCause::Waited {
                since_ms: 10_000,
                waited_ms: None,
            },
        );
        // Opening another chat commits nothing.
        assert!(!tracker.try_commit(&[(HostId::Local, sid(3))], |_, _| true));
        // Opening the second agent's chat commits it and drops the first.
        assert!(tracker.try_commit(&[(HostId::Local, sid(2))], |_, _| true));
        assert!(!tracker.try_commit(&[(HostId::Local, sid(1))], |_, _| true));

        // Freezing the wait duration persists once and ignores later calls.
        assert!(tracker.freeze_wait(&HostId::Local, sid(2), 360_000));
        assert!(!tracker.freeze_wait(&HostId::Local, sid(2), 999_000));

        // Reloading after a restart keeps the ignored offer and its frozen wait.
        let reloaded = OfferTracker::load(dir.path().to_path_buf(), false);
        let visible = reloaded
            .visible_offer(false, Some(Status::NotDetermined))
            .expect("ignored offer survives restart");
        assert_eq!(visible.host, HostId::Local);
        assert_eq!(visible.session, sid(2));
        assert_eq!(
            visible.cause,
            OfferCause::Waited {
                since_ms: 10_000,
                waited_ms: Some(360_000),
            }
        );
    }

    #[test]
    fn decline_and_existing_enabled_retire_across_restart() {
        let dir = tempfile::tempdir().unwrap();
        let mut tracker = OfferTracker::load(dir.path().to_path_buf(), false);
        tracker.note_away_alert(HostId::Local, sid(1), OfferCause::Finished);
        assert!(tracker.try_commit(&[(HostId::Local, sid(1))], |_, _| true));
        assert!(tracker.retire());

        // Reloading stays retired and never accepts new away alerts.
        let mut reloaded = OfferTracker::load(dir.path().to_path_buf(), false);
        assert_eq!(*reloaded.state(), OfferState::Retired);
        reloaded.note_away_alert(HostId::Local, sid(2), OfferCause::Finished);
        assert!(!reloaded.try_commit(&[(HostId::Local, sid(2))], |_, _| true));
        assert!(
            reloaded
                .visible_offer(false, Some(Status::NotDetermined))
                .is_none()
        );

        // Existing user with banners already enabled starts retired and stays
        // retired even if banners are turned off before the next launch.
        let enabled_dir = tempfile::tempdir().unwrap();
        let existing = OfferTracker::load(enabled_dir.path().to_path_buf(), true);
        assert_eq!(*existing.state(), OfferState::Retired);
        let later_off = OfferTracker::load(enabled_dir.path().to_path_buf(), false);
        assert_eq!(*later_off.state(), OfferState::Retired);
    }

    #[test]
    fn unavailable_and_denied_hide_offer_without_retiring() {
        let dir = tempfile::tempdir().unwrap();
        let mut tracker = OfferTracker::load(dir.path().to_path_buf(), false);
        tracker.note_away_alert(HostId::Local, sid(1), OfferCause::Finished);
        assert!(tracker.try_commit(&[(HostId::Local, sid(1))], |_, _| true));

        for blocked in [
            None,
            Some(Status::Unavailable),
            Some(Status::Denied),
            Some(Status::Authorized {
                alerts: false,
                badges: true,
            }),
        ] {
            assert!(tracker.visible_offer(false, blocked).is_none());
        }
        // Once banners become possible again, the offer is still intact.
        assert!(
            tracker
                .visible_offer(false, Some(Status::NotDetermined))
                .is_some()
        );
        assert!(
            tracker
                .visible_offer(
                    false,
                    Some(Status::Authorized {
                        alerts: true,
                        badges: false,
                    }),
                )
                .is_some()
        );
    }
}
