//! `chasm update` and `chasm changelog`: the updater ([`chasm_update`]) and
//! the release notes from the command line.

use std::fs::File;
use std::io::{self, BufRead as _, IsTerminal as _, Write as _};
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

use anyhow::{Context as _, Result, bail};
use chasm_core::channel::ChannelPaths;
use chasm_update::{Error, Offer, Progress, Target, Updater, changelog};
use semver::Version;
use serde_json::json;

#[derive(clap::Args)]
pub(crate) struct UpdateCmd {
    /// Install without asking
    #[arg(short, long)]
    yes: bool,
    /// Only say whether a newer release exists: exit 0 if one does, 1 if
    /// not, 2 if the check failed
    #[arg(long, conflicts_with = "yes")]
    check: bool,
    /// Print the outcome as one JSON object
    #[arg(long)]
    json: bool,
}

#[derive(clap::Args)]
pub(crate) struct ChangelogCmd {
    /// Print only the releases after this version
    #[arg(long, value_name = "VERSION")]
    since: Option<Version>,
}

/// Prints the release notes built into this chasm.
pub(crate) fn changelog(cmd: &ChangelogCmd) -> ExitCode {
    print!(
        "{}",
        changelog::text(changelog::EMBEDDED, cmd.since.as_ref())
    );
    ExitCode::SUCCESS
}

/// Checks for a newer release and, unless only checking, installs it over
/// this installation and has its chasmd replace the running one.
pub(crate) fn run(paths: &ChannelPaths, cmd: &UpdateCmd) -> Result<ExitCode> {
    let updater = match Updater::for_process(&paths.data_dir) {
        Ok(updater) => updater,
        Err(e) if cmd.check => return Ok(check_failed(cmd, &e)),
        Err(e) => return Err(e.into()),
    };
    // `--check` only reports, so it leaves an earlier update's previous
    // installation alone.
    if !cmd.check {
        chasm_update::cleanup(&updater.state);
    }
    let cancel = AtomicBool::new(false);
    let current = updater.current.version.clone();
    let offer = match updater.check(&cancel) {
        Ok(offer) => offer,
        Err(e) if cmd.check => return Ok(check_failed(cmd, &e)),
        Err(e) => return Err(e).context("cannot check for updates"),
    };
    if cmd.check {
        report_check(cmd, &current, offer.as_ref());
        return Ok(if offer.is_some() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        });
    }
    let Some(offer) = offer else {
        if cmd.json {
            println!(
                "{}",
                json!({ "current": current.to_string(), "available": null })
            );
        } else {
            println!("chasm {current} is up to date");
        }
        return Ok(ExitCode::SUCCESS);
    };
    if !cmd.json {
        print_offer(&current, &offer);
    }
    let target = match Target::running() {
        Ok(target) => target,
        Err(why) => {
            if cmd.json {
                println!(
                    "{}",
                    json!({
                        "current": current.to_string(),
                        "available": offer.version().to_string(),
                        "error": why.to_string(),
                    })
                );
            } else {
                eprintln!("chasm: {why}");
            }
            return Ok(ExitCode::FAILURE);
        }
    };
    if !cmd.yes && !confirm(&offer, &target)? {
        eprintln!("not updated");
        return Ok(ExitCode::FAILURE);
    }

    let mut progress = progress_printer();
    let download = updater
        .download(&offer, &mut progress, &cancel)
        .context("cannot download the update")?;
    eprint!(
        "{}",
        if io::stderr().is_terminal() {
            "\r\x1b[K"
        } else {
            ""
        }
    );
    let app_open = app_connected(paths);
    let installed = match updater.install(&download, &target, &cancel) {
        Ok(installed) => installed,
        // Says the new build is installed already.
        Err(e @ Error::AfterSwap(_)) => return Err(e.into()),
        Err(e) => return Err(e).context("cannot install the update"),
    };
    let version = offer.version();
    if !cmd.json {
        if installed.already {
            println!(
                "{} already has chasm {version} or newer",
                target.path().display()
            );
        } else {
            println!("installed chasm {version} in {}", target.path().display());
        }
    }
    let handover = installed.handover(false)?;
    if !cmd.json {
        print!("{handover}");
        if app_open {
            println!("The chasm app is open: quit and reopen it to use chasm {version}.");
        }
    } else {
        println!(
            "{}",
            json!({
                "current": current.to_string(),
                "available": version.to_string(),
                "installed": true,
                "already": installed.already,
                "path": target.path(),
                "app_open": app_open,
            })
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn check_failed(cmd: &UpdateCmd, error: &Error) -> ExitCode {
    if cmd.json {
        println!("{}", json!({ "error": error.to_string() }));
    } else {
        eprintln!("chasm: cannot check for updates: {error}");
    }
    ExitCode::from(2)
}

fn report_check(cmd: &UpdateCmd, current: &Version, offer: Option<&Offer>) {
    if cmd.json {
        let value = match offer {
            Some(offer) => json!({
                "current": current.to_string(),
                "available": offer.version().to_string(),
                "date": offer.manifest.date,
                "notes": notes_text(offer),
            }),
            None => json!({ "current": current.to_string(), "available": null }),
        };
        println!("{value}");
    } else {
        match offer {
            Some(offer) => print_offer(current, offer),
            None => println!("chasm {current} is up to date"),
        }
    }
}

/// The offer's release notes, every release since the running one.
fn notes_text(offer: &Offer) -> String {
    changelog::text(&offer.changelog, Some(&offer.current.version))
}

fn print_offer(current: &Version, offer: &Offer) {
    println!(
        "chasm {} is available (this is {current})\n",
        offer.version()
    );
    print!("{}", notes_text(offer));
}

/// Asks on the terminal whether to install.
fn confirm(offer: &Offer, target: &Target) -> Result<bool> {
    if !io::stdin().is_terminal() {
        bail!("not a terminal: pass --yes to install without asking");
    }
    eprint!(
        "\nInstall chasm {} in {}? [y/N] ",
        offer.version(),
        target.path().display()
    );
    io::stderr().flush()?;
    let mut answer = String::new();
    io::stdin().lock().read_line(&mut answer)?;
    Ok(matches!(answer.trim(), "y" | "Y" | "yes"))
}

/// Shows a download's progress on a terminal's stderr.
fn progress_printer() -> impl FnMut(Progress) {
    let tty = io::stderr().is_terminal();
    let mut shown = None;
    move |p: Progress| {
        if !tty || p.total == 0 {
            return;
        }
        let percent = p.done * 100 / p.total;
        if shown != Some(percent) {
            shown = Some(percent);
            eprint!(
                "\r\x1b[Kdownloading: {percent}% of {:.1} MB",
                p.total as f64 / 1e6
            );
        }
    }
}

/// Whether an app is connected to the channel's chasmd, which holds the
/// channel's UI lock for it.
fn app_connected(paths: &ChannelPaths) -> bool {
    File::open(paths.data_dir.join(UI_LOCK)).is_ok_and(|file| file.try_lock().is_err())
}

/// chasmd's lock for a connected app (`chasm_daemon::publish::UI_LOCK`).
const UI_LOCK: &str = "ui.lock";
