//! How an action reaches the device: one step at a time, each let through
//! only while its actor is in control.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use chasm_device_protocol::{Actor, Aim, InputEvent, Stop};

use crate::backend::{BackendError, TextFocus};
use crate::clock::Halt;
use crate::secrets::Certainty;
use crate::shim::{Shim, Source};

/// What a backend performs an action, or enters text, with. Once the actor
/// loses control every step fails with [`StepError::Stopped`], and the
/// backend should return that at once. What it left held down on the device
/// is lifted by then.
pub struct Steps<'a> {
    pub(crate) shim: &'a Shim,
    pub(crate) source: Source,
    pub(crate) actor: Actor,
    pub(crate) halt: Arc<Halt>,
    pub(crate) limit: Duration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StepError {
    /// The actor lost control, or the action was ended.
    Stopped,
    Device(BackendError),
}

impl fmt::Display for StepError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StepError::Stopped => f.write_str("stopped"),
            StepError::Device(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for StepError {}

impl From<BackendError> for StepError {
    fn from(e: BackendError) -> Self {
        StepError::Device(e)
    }
}

impl From<StepError> for Stop {
    fn from(e: StepError) -> Self {
        match e {
            StepError::Stopped => Stop::Cancelled,
            StepError::Device(e) => e.into(),
        }
    }
}

impl Steps<'_> {
    /// Sends one event to the device through [`crate::Backend::input`].
    pub fn input(&self, event: InputEvent) -> Result<(), StepError> {
        self.shim.step_input(self, event)
    }

    /// Tells whoever follows the device where the action's first touch goes.
    pub fn aim(&self, aim: Aim) -> Result<(), StepError> {
        self.shim.step_aim(self, aim)
    }

    /// Enters `text`, or a part of it, by calling `enter`, which must be
    /// quick. `focus` is the field it goes into, as the backend found it
    /// just before.
    pub fn text(
        &self,
        text: &str,
        focus: TextFocus,
        enter: impl FnOnce() -> Result<(), BackendError>,
    ) -> Result<(), StepError> {
        self.shim.step_text(self, text, focus, enter)
    }

    /// Keeps `text` out of the journal from here on. For a secret that is
    /// entered key by key, which [`Steps::text`] doesn't see.
    /// `focus` is where it goes.
    pub fn learn(&self, text: &str, focus: TextFocus) {
        self.shim.secrets.learn(text, Certainty::of(focus));
    }

    /// Waits on the run's clock.
    pub fn wait(&self, duration: Duration) -> Result<(), StepError> {
        self.shim.clock.wait(duration, &self.halt);
        if self.is_stopped() {
            return Err(StepError::Stopped);
        }
        Ok(())
    }

    pub fn is_stopped(&self) -> bool {
        self.halt.is_set()
    }

    /// Nanoseconds on the run's clock.
    pub fn now_ns(&self) -> u64 {
        self.shim.clock.now_ns()
    }

    /// How long to wait for the interface to settle, from the start of the
    /// action.
    pub fn limit(&self) -> Duration {
        self.limit
    }
}
