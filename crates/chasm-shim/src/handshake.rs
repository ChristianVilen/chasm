//! Connection admission and controller fencing for both shim modes.

use chasm_run::fence::Fence;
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
/// [`admit`], so a client meant for another run never fences this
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

/// [`Fence::admit`], refusing in this protocol's terms. The caller sends the
/// controller it fences `Fenced` and closes it.
pub(crate) fn admit(
    fence: &mut Fence,
    role: Role,
    epoch: u64,
) -> Result<(u64, Option<u64>), Event> {
    fence
        .admit(role == Role::Controller, epoch)
        .map_err(|stale| {
            refused(
                Refusal::StaleEpoch,
                None,
                format!("epoch {epoch} is below {}", stale.accepted),
            )
        })
}

/// `Fenced`, for a controller another one took over from.
pub(crate) fn fenced(epoch: u64) -> Event {
    refused(Refusal::Fenced, None, format!("epoch {epoch} took over"))
}
