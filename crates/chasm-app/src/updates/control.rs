//! Dev control's `update` requests: read the updater's state, drive it as
//! the user would, or put it in a state the network and the installer
//! would, for demos and end-to-end tests (`scripts/demo-app update`).

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use chasm_update::{NotUpdatable, Progress, Target};
use gpui::App;
use semver::Version;

use super::{Check, Failure, Phase, Updates, fake};

pub const USAGE: &str = "usage: update state | check | open | whats-new | restart | \
     fake offer VERSION [BYTES [CHANGELOG]] | fake progress BYTES | fake ready | \
     fake checking | fake check-failed MESSAGE | fake download-failed MESSAGE | \
     fake verify-failed MESSAGE | fake restarting | \
     fake restart-failed swapped|kept MESSAGE | fake held N | fake newer BUILD_ID | \
     fake target stable|source|other|unknown | fake from VERSION | \
     fake perform fail-kept|fail-swapped|hang";

/// Runs `update ARGS`, answering with the state after it.
pub fn run(args: &[&str], cx: &mut App) -> Result<String> {
    let updates = Updates::try_global(cx).context("the app has no updater")?;
    let rest = |from: usize| args.get(from..).unwrap_or_default().join(" ");
    updates.update(cx, |u, cx| -> Result<()> {
        match args {
            ["state"] => {}
            ["check"] => u.check_for_updates(cx),
            ["open"] => u.open(cx),
            ["whats-new"] => u.whats_new(cx),
            ["restart"] => u.restart(false, cx),
            ["fake", "offer", version, more @ ..] => {
                let version = Version::parse(version).context("expected a version")?;
                let size = match more.first() {
                    Some(n) => n.parse().context("expected a size in bytes")?,
                    None => 43_200_000,
                };
                let changelog = match more.get(1) {
                    Some(path) => {
                        std::fs::read_to_string(path).with_context(|| format!("read {path}"))?
                    }
                    None => chasm_update::changelog::EMBEDDED.to_owned(),
                };
                let offer = fake::offer(u.current(), version, size, changelog);
                u.fake_offer(offer, cx);
            }
            ["fake", "progress", done] => {
                let total = u.offer().context("no offer")?.asset.size;
                let done = done.parse().context("expected bytes")?;
                u.fake_phase(Phase::Downloading(Progress { done, total }), cx);
            }
            ["fake", "ready"] => u.fake_ready(PathBuf::from("/nonexistent/fake.tar.gz"), cx),
            ["fake", "checking"] => u.fake_check(Check::Running { manual: true }, cx),
            ["fake", "check-failed", ..] => u.fake_check(
                Check::Failed {
                    message: rest(2),
                    network: true,
                },
                cx,
            ),
            ["fake", "download-failed", ..] => u.fake_phase(Phase::DownloadFailed(rest(2)), cx),
            ["fake", "verify-failed", ..] => u.fake_phase(Phase::VerifyFailed(rest(2)), cx),
            ["fake", "restarting"] => u.fake_phase(Phase::Restarting, cx),
            ["fake", "restart-failed", how @ ("swapped" | "kept"), ..] => u.fake_phase(
                Phase::RestartFailed {
                    swapped: *how == "swapped",
                    message: rest(3),
                },
                cx,
            ),
            ["fake", "held", n] => {
                let n: usize = n.parse().context("expected a count")?;
                u.fake_held((n > 0).then_some(n), cx);
            }
            ["fake", "newer", id] => u.fake_newer_installed(Some((*id).to_owned()), cx),
            ["fake", "target", which] => {
                let target = match *which {
                    "stable" if cfg!(target_os = "linux") => Ok(Target::LinuxTree {
                        tree: "/nonexistent/chasm".into(),
                        channel: "stable".into(),
                        dest: "/nonexistent".into(),
                        bin_dir: "/nonexistent/bin".into(),
                        data_home: "/nonexistent/share".into(),
                    }),
                    #[cfg(windows)]
                    "stable" => Ok(Target::WindowsTree {
                        tree: r"C:\nonexistent\Chasm".into(),
                    }),
                    #[cfg(not(windows))]
                    "stable" => Ok(Target::MacBundle {
                        bundle: "/nonexistent/Chasm.app".into(),
                    }),
                    "source" => Err(NotUpdatable::SourceBuild {
                        exe: "/nonexistent/target/debug/chasm-app".into(),
                    }),
                    "other" => Err(NotUpdatable::OtherBundle {
                        bundle: "/Applications/Chasm (preview).app".into(),
                        reason: "not the stable channel".into(),
                    }),
                    "unknown" => Err(NotUpdatable::UnknownLayout {
                        path: "/opt/chasm".into(),
                        reason: "not where the installer put it".into(),
                    }),
                    _ => bail!(USAGE),
                };
                u.fake_target(target, cx);
            }
            ["fake", "from", version] => {
                let from = Version::parse(version).context("expected a version")?;
                u.fake_updated_from(from, cx);
            }
            ["fake", "perform", how] => {
                let how = (*how).to_owned();
                if !matches!(how.as_str(), "fail-kept" | "fail-swapped" | "hang") {
                    bail!(USAGE);
                }
                u.fake_perform(Arc::new(move |_, _| {
                    if how == "hang" {
                        std::thread::sleep(std::time::Duration::from_secs(3600));
                    }
                    Err(Failure {
                        swapped: how == "fail-swapped",
                        unverified: false,
                        message: "fake failure".into(),
                    })
                }));
            }
            _ => bail!(USAGE),
        }
        Ok(())
    })?;
    Ok(updates.read(cx).describe())
}
