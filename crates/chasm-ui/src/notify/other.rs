//! Platforms without notification or Dock support: nothing is bundled and
//! the badge is dropped.

use super::{Native, Status};

#[derive(Default)]
pub(super) struct System {}

impl Native for System {
    fn listen(&self, _: async_channel::Sender<String>) {}
    fn post(&self, _: &str, _: &str, _: &str, _: Option<&str>) {}
    fn dismiss(&self, _: &str) {}

    fn bundled(&self) -> bool {
        false
    }

    fn request_authorization(&self, done: Box<dyn FnOnce(Result<bool, String>) + Send>) {
        done(Ok(false));
    }

    fn status(&self, done: Box<dyn FnOnce(Status) + Send>) {
        done(Status::Unavailable);
    }

    fn set_badge_label(&self, _: Option<&str>) {}

    fn badge_label(&self) -> Option<String> {
        None
    }
}
