use std::fmt;

/// Why something could not be done with a simulator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SimulatorError {
    /// This Mac or simulator runtime lacks something the operation needs.
    Unavailable(String),
    /// The device set has no device with this UDID.
    NoSuchDevice(String),
    /// The device isn't running. `state` is CoreSimulator's word for it.
    NotBooted { state: String },
    /// The device's input service isn't connected, or was restarted.
    /// [`connect`](super::Simulator::connect) connects to it.
    NotConnected,
    /// The device's side didn't answer in time.
    Unresponsive(&'static str),
    /// The connection to the device's input service dropped, and with it the
    /// touch in progress.
    TouchLost,
    /// The touch was ended by another one starting, or by
    /// [`release`](super::Simulator::release).
    TouchTaken,
    /// A touch moved or ended without having started.
    NoTouch,
    /// The guest helper ended or stopped answering in the middle of a request
    /// that must not be repeated. The next request starts a new one.
    HelperLost,
    /// No app is in front, or it isn't answering accessibility requests.
    Unreadable(String),
    /// The device refused the request.
    Refused(String),
    /// An answer that this version doesn't understand.
    Malformed(String),
}

impl fmt::Display for SimulatorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SimulatorError::Unavailable(what) => write!(f, "unavailable: {what}"),
            SimulatorError::NoSuchDevice(udid) => {
                write!(f, "no simulator {udid} in this device set")
            }
            SimulatorError::NotBooted { state } => {
                write!(f, "the simulator is not booted ({state})")
            }
            SimulatorError::NotConnected => {
                f.write_str("the simulator's input service is starting")
            }
            SimulatorError::Unresponsive(what) => write!(f, "{what} did not answer in time"),
            SimulatorError::TouchLost => f.write_str("the simulator dropped the touch in progress"),
            SimulatorError::TouchTaken => f.write_str("another touch took over"),
            SimulatorError::NoTouch => f.write_str("no touch is in progress"),
            SimulatorError::HelperLost => f.write_str("the simulator helper ended mid-request"),
            SimulatorError::Unreadable(why) => write!(f, "the screen could not be read: {why}"),
            SimulatorError::Refused(why) => write!(f, "the simulator refused: {why}"),
            SimulatorError::Malformed(what) => write!(f, "unexpected answer: {what}"),
        }
    }
}

impl std::error::Error for SimulatorError {}

pub type Result<T> = std::result::Result<T, SimulatorError>;
