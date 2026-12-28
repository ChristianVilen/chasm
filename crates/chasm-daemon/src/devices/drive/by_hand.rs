//! What the user does in the device's pane that is no touch: opening a link
//! and launching an app.
//!
//! It is as good as by hand, so it takes control of the device as a touch
//! does. The shim gives it as the step begins, which ends what an agent is
//! doing, and only then does this wait for its turn. The user keeps control
//! afterwards. Nothing is looked at or waited for: they see what comes.

use chasm_device_protocol::shown_link;
use chasm_protocol::{DeviceInput, DeviceOutcome, DeviceReport};
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;

use super::super::core::{Core, lock};
use super::super::probe::{Launch, Running};
use super::super::sim::SimError;
use super::super::store::{self, Launched};
use super::{Driver, not_done, plain, report, undone};

/// How much of a link's scheme or of a reason is told.
const TOLD: usize = 200;

impl Core {
    /// The app that was launched last on the device `udid`.
    pub(super) fn launched(&self, udid: &str) -> Option<Launched> {
        let id = self.device_of(udid)?;
        store::device(&self.db(), &id).ok()??.launched
    }

    fn note_launched(&self, udid: &str, app: &Launched) {
        let Some(id) = self.device_of(udid) else {
            return;
        };
        let noted = store::set_launched(&self.db(), &id, Some(app));
        if let Err(e) = noted {
            eprintln!("chasmd: cannot note what was launched on {udid}: {e}");
        }
        self.changed();
    }
}

impl Driver<'_> {
    /// Opens a link or launches an app for the user in the device's pane.
    pub(super) fn act_by_hand(&self, input: &DeviceInput) -> DeviceReport {
        let waiting = &self.run.shown.by_hand;
        waiting.fetch_add(1, Ordering::SeqCst);
        let begun = self.begin(self.doing(input));
        let turn = begun.map(|()| lock(&self.run.shown.acting));
        waiting.fetch_sub(1, Ordering::SeqCst);
        let done = {
            let _turn = match turn {
                Ok(turn) => turn,
                Err(early) => return *early,
            };
            match input {
                _ if self.gone.load(Ordering::SeqCst) => {
                    Err(not_done("Nobody waits for it anymore.", ""))
                }
                DeviceInput::OpenUrl { url } => self
                    .open_link(url)
                    .map_err(|e| report(undone(&e), in_words(&e), "")),
                DeviceInput::Launch { bundle, args, env } => self
                    .launch_by_hand(bundle, args, env)
                    .map_err(|(outcome, why)| report(outcome, why, "")),
                _ => Err(not_done("That can't be done by hand.", "")),
            }
        };
        let done = match done {
            Ok(()) => report(DeviceOutcome::Done, "", ""),
            Err(failed) => {
                self.because(&*failed.message);
                failed
            }
        };
        self.tell_end(&done, false);
        done
    }

    fn launch_by_hand(
        &self,
        bundle: &str,
        args: &[String],
        env: &BTreeMap<String, String>,
    ) -> Result<(), (DeviceOutcome, String)> {
        let launched = self.launch(bundle, args, env);
        launched.map(drop).map_err(|e| {
            let is_there =
                bundle.starts_with("com.apple.") || self.core.sims.app(self.udid, bundle).is_some();
            if is_there {
                return (undone(&e), in_words(&e));
            }
            let known = self.core.launched(self.udid);
            let name = known.filter(|app| app.bundle == bundle).map(|app| app.name);
            let name = name.unwrap_or_else(|| self.app_name(bundle));
            let what = format!("{name} isn't installed on the device anymore.");
            (DeviceOutcome::NotDone, what)
        })
    }

    /// Launches an app and keeps how, for it to be launched so again.
    pub(super) fn launch(
        &self,
        bundle: &str,
        args: &[String],
        env: &BTreeMap<String, String>,
    ) -> Result<Running, SimError> {
        let output = self.run.state().and_then(|s| s.output);
        let launch = Launch {
            output: output.as_ref(),
            worktree: self.worktree,
            udid: self.udid,
            bundle,
            args,
            env,
            probe: self.probe,
        };
        let running = self.core.probes.launch(&*self.core.sims, &launch)?;
        let app = Launched {
            bundle: bundle.to_owned(),
            name: self.app_name(bundle),
            args: args.to_vec(),
            env: env.clone(),
        };
        self.core.note_launched(self.udid, &app);
        Ok(running)
    }

    pub(super) fn open_link(&self, url: &str) -> Result<(), SimError> {
        let max = chasm_protocol::DEVICE_LINK_MAX;
        if url.len() > max {
            return Err(SimError::Refused(format!(
                "the link is too long: it has {} bytes, and a device takes at most {max}",
                url.len()
            )));
        }
        let opened = self.core.sims.open_url(self.udid, url);
        opened.map_err(|e| match e {
            // Its tool repeats the link.
            SimError::Failed(why) => SimError::Failed(why.replace(url, &shown_link(url))),
            e => e,
        })
    }
}

/// Why something failed, in a sentence for people. Empty where only a tool's
/// own words tell.
pub(super) fn in_words(e: &SimError) -> String {
    if matches!(
        e,
        SimError::Failed(_) | SimError::Half(_) | SimError::Stopped
    ) {
        return String::new();
    }
    let why = plain(&e.problem().message.replace('`', ""), TOLD);
    let mut why = why.chars();
    let first = why.next().map(|c| c.to_ascii_uppercase());
    first.into_iter().chain(why).chain(['.']).collect()
}
