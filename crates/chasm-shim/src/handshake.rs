//! Connection admission and controller fencing for both shim modes.

use chasm_run::session_dir::Intent;
use chasm_shim_protocol::{Event, Features, Gated, PROTOCOL, Refusal, Request, Role};

pub(crate) fn refused(reason: Refusal, req_id: Option<u128>, detail: impl Into<String>) -> Event {
    Event::Refused {
        reason,
        req_id,
        detail: detail.into(),
    }
}

/// A `Hello` that passed the checks every shim makes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Hello {
    pub epoch: u64,
    pub role: Role,
    pub frames: bool,
    /// The features the connection uses: those the client offered that
    /// the shim supports.
    pub features: Features,
}

/// Checks a connection's first message against the run: protocol, channel
/// and, when given, session and run IDs. A mismatch is refused here, before
/// [`Roles::admit`], so a client meant for another run never fences this
/// run's controller.
pub(crate) fn check_hello(
    intent: &Intent,
    first: Result<Option<Request>, chasm_shim_protocol::Error>,
    supported: impl FnOnce(&Hello) -> Features,
) -> Result<Hello, Event> {
    let Ok(Some(Request::Hello {
        protocol,
        channel,
        epoch,
        role,
        frames,
        session_id,
        run_id,
        features,
    })) = first
    else {
        return Err(refused(Refusal::BadRequest, None, "expected Hello"));
    };
    if !chasm_shim_protocol::speaks(protocol) {
        return Err(refused(
            Refusal::UnsupportedProtocol,
            None,
            format!("shim speaks protocol {PROTOCOL}"),
        ));
    }
    if channel != intent.channel {
        return Err(refused(
            Refusal::WrongChannel,
            None,
            format!("shim channel is {}", intent.channel),
        ));
    }
    if session_id.is_some_and(|s| s != intent.session_id) {
        return Err(refused(
            Refusal::WrongSession,
            None,
            format!("shim session is {}", intent.session_id),
        ));
    }
    // `WrongSession` covers the run too: a new refusal variant would not
    // decode on older clients.
    if run_id.is_some_and(|r| r != intent.run_id) {
        return Err(refused(
            Refusal::WrongSession,
            None,
            format!(
                "shim run is {} of session {}",
                intent.run_id, intent.session_id
            ),
        ));
    }
    let mut hello = Hello {
        epoch,
        role,
        frames,
        features,
    };
    hello.features = features.intersection(supported(&hello));
    Ok(hello)
}

pub(crate) fn check_request(request: &Request, features: Features) -> Result<(), Event> {
    if let Request::Hello { .. } = request {
        return Err(refused(Refusal::BadRequest, None, "already said Hello"));
    }
    let required = request.required_features();
    if !features.contains(required) {
        let detail = format!("needs features {:#x}, not negotiated", required.0);
        return Err(refused(Refusal::Unsupported, None, detail));
    }
    Ok(())
}

/// Connection IDs and the controller fencing rule.
#[derive(Default)]
pub(crate) struct Roles {
    /// Highest controller epoch accepted.
    pub epoch: u64,
    pub controller: Option<u64>,
    next_conn: u64,
}

impl Roles {
    /// Assigns an ID to a new connection. A controller with an epoch at
    /// least the highest seen takes over; the ID of the controller it fences
    /// is returned with the new ID, and the caller sends it `Fenced` and
    /// closes it. An equal epoch is accepted so the same chasmd can
    /// reconnect; chasmd raises its epoch on every start. A shim serves one
    /// run and refuses a `Hello` for another, so an equal epoch can't come
    /// from chasmd attaching to a different run.
    pub fn admit(&mut self, role: Role, epoch: u64) -> Result<(u64, Option<u64>), Event> {
        let mut fenced = None;
        if role == Role::Controller {
            if epoch < self.epoch {
                return Err(refused(
                    Refusal::StaleEpoch,
                    None,
                    format!("epoch {epoch} is below {}", self.epoch),
                ));
            }
            fenced = self.controller.take();
            self.epoch = epoch;
        }
        self.next_conn += 1;
        let id = self.next_conn;
        if role == Role::Controller {
            self.controller = Some(id);
        }
        Ok((id, fenced))
    }

    /// Forgets `id` as the controller, if it is.
    pub fn release(&mut self, id: u64) {
        if self.controller == Some(id) {
            self.controller = None;
        }
    }
}

/// `Fenced`, for a controller another one took over from.
pub(crate) fn fenced(epoch: u64) -> Event {
    refused(Refusal::Fenced, None, format!("epoch {epoch} took over"))
}
