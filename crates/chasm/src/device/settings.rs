//! The commands that set a device up, and the one that finds what an app
//! saved.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Result, bail};
use chasm_protocol::{
    DEVICE_SERVICES, DEVICE_TEXT_SIZES, DeviceAppearance, DeviceLocation, DeviceOutcome,
    DevicePermission, DeviceReport, DeviceSetting, DeviceVerb,
};
use clap::builder::{PossibleValue, StringValueParser, TypedValueParser};

use super::verbs::Until;
use super::{At, Cli, report, utf8};

#[derive(clap::Subcommand)]
pub enum Verb {
    /// Set light or dark mode, or print which is set
    #[command(display_order = 2)]
    Appearance {
        to: Option<Appearance>,
        #[command(flatten)]
        until: Until,
        #[command(flatten)]
        at: At,
    },
    /// Set the size of text, or print which is set and which there are
    #[command(display_order = 2)]
    TextSize {
        #[arg(value_parser = clap::builder::PossibleValuesParser::new(DEVICE_TEXT_SIZES))]
        to: Option<String>,
        #[command(flatten)]
        until: Until,
        #[command(flatten)]
        at: At,
    },
    /// Allow or deny an app something, or have it ask again. With a bundle
    /// ID alone, print how each stands for it; without arguments, list what
    /// for. iOS may end the app.
    #[command(display_order = 2)]
    Permission {
        /// allow, deny, ask (as if the app had never asked) or, alone, a
        /// bundle ID
        #[arg(value_name = "allow|deny|ask|BUNDLE", value_parser = FirstParser)]
        to: Option<First>,
        /// What for, such as photos
        service: Option<String>,
        /// The app's bundle ID, such as com.example.App
        bundle: Option<String>,
        #[command(flatten)]
        until: Until,
        #[command(flatten)]
        at: At,
    },
    /// Set where the device says it is, or print it
    #[command(display_order = 2)]
    Location {
        /// Latitude and longitude, such as 60.17,24.94, or off
        #[arg(value_name = "LAT,LON|off", allow_hyphen_values = true, value_parser = place)]
        to: Option<Place>,
        #[command(flatten)]
        until: Until,
        #[command(flatten)]
        at: At,
    },
    /// Add photos and videos to the device's library
    #[command(display_order = 2)]
    AddPhotos {
        /// Photos and videos on this machine, such as ~/Desktop/cat.jpg
        #[arg(required = true)]
        files: Vec<PathBuf>,
        #[command(flatten)]
        until: Until,
        #[command(flatten)]
        at: At,
    },
    /// End an app, as before changing its data
    #[command(display_order = 2)]
    Quit {
        /// The app's bundle ID, such as com.example.App
        bundle: String,
        #[command(flatten)]
        until: Until,
        #[command(flatten)]
        at: At,
    },
    /// Print the folders in which an app and its app groups keep their data
    #[command(display_order = 2)]
    Data {
        /// The app's bundle ID, such as com.example.App
        bundle: String,
        #[command(flatten)]
        at: At,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
pub enum Appearance {
    Light,
    Dark,
}

/// What `permission` begins with.
#[derive(Clone)]
pub enum First {
    To(DevicePermission),
    App(String),
}

/// Reads a [`First`], and has clap name the words for help and completion.
#[derive(Clone)]
struct FirstParser;

impl TypedValueParser for FirstParser {
    type Value = First;

    fn parse_ref(
        &self,
        cmd: &clap::Command,
        arg: Option<&clap::Arg>,
        value: &OsStr,
    ) -> Result<First, clap::Error> {
        let text = StringValueParser::new().parse_ref(cmd, arg, value)?;
        Ok(match text.as_str() {
            "allow" => First::To(DevicePermission::Allow),
            "deny" => First::To(DevicePermission::Deny),
            "ask" => First::To(DevicePermission::Ask),
            _ => First::App(text),
        })
    }

    fn possible_values(&self) -> Option<Box<dyn Iterator<Item = PossibleValue> + '_>> {
        let words = ["allow", "deny", "ask"].map(PossibleValue::new);
        Some(Box::new(words.into_iter()))
    }
}

enum Asked {
    Services,
    Of(String),
    Set(DevicePermission, String, String),
}

fn asked(to: Option<First>, service: Option<String>, bundle: Option<String>) -> Result<Asked> {
    Ok(match (to, service, bundle) {
        (None, ..) => Asked::Services,
        (Some(First::App(app)), None, None) => Asked::Of(app),
        (Some(First::To(to)), Some(service), Some(bundle)) => Asked::Set(to, service, bundle),
        _ => bail!("expected `permission allow|deny|ask SERVICE BUNDLE` or `permission BUNDLE`"),
    })
}

#[derive(Clone, Copy)]
pub struct Place(Option<DeviceLocation>);

fn place(text: &str) -> Result<Place, String> {
    match text {
        "off" => Ok(Place(None)),
        text => text.parse().map(|place| Place(Some(place))),
    }
}

/// Which of the settings is asked for.
#[derive(Clone, Copy)]
enum Which {
    Appearance,
    TextSize,
    Location,
}

pub fn run(cli: &mut Cli<'_>, verb: Verb) -> Result<ExitCode> {
    let (until, at, setting) = match verb {
        Verb::Appearance { to, until, at } => {
            let Some(to) = to else {
                until.is_none()?;
                return tell(cli, &at, Which::Appearance);
            };
            let to = match to {
                Appearance::Light => DeviceAppearance::Light,
                Appearance::Dark => DeviceAppearance::Dark,
            };
            (until, at, DeviceSetting::Appearance { to })
        }
        Verb::TextSize { to, until, at } => match to {
            Some(to) => (until, at, DeviceSetting::TextSize { to }),
            None => {
                until.is_none()?;
                return tell(cli, &at, Which::TextSize);
            }
        },
        Verb::Permission {
            to,
            service,
            bundle,
            until,
            at,
        } => match asked(to, service, bundle)? {
            Asked::Set(to, service, bundle) => {
                let setting = DeviceSetting::Permission {
                    service,
                    bundle,
                    to,
                };
                (until, at, setting)
            }
            Asked::Of(bundle) => {
                until.is_none()?;
                let worktree = cli.worktree(&at)?;
                let verb = DeviceVerb::Permissions { bundle };
                return cli.drive(&worktree, verb, at.json, None);
            }
            Asked::Services => {
                until.is_none()?;
                match at.json {
                    true => println!(
                        "{}",
                        serde_json::to_string(&BTreeMap::from(DEVICE_SERVICES))?
                    ),
                    false => print!("{}", services()),
                }
                return Ok(ExitCode::SUCCESS);
            }
        },
        Verb::Location { to, until, at } => match to {
            Some(Place(to)) => (until, at, DeviceSetting::Location { to }),
            None => {
                until.is_none()?;
                return tell(cli, &at, Which::Location);
            }
        },
        Verb::AddPhotos { files, until, at } => {
            let files = (files.iter())
                .map(|file| utf8(&std::path::absolute(file)?))
                .collect::<Result<_>>()?;
            (until, at, DeviceSetting::AddPhotos { files })
        }
        Verb::Quit { bundle, until, at } => (until, at, DeviceSetting::Quit { bundle }),
        Verb::Data { bundle, at } => {
            let worktree = cli.worktree(&at)?;
            return cli.drive(&worktree, DeviceVerb::Data { bundle }, at.json, None);
        }
    };
    let worktree = cli.worktree(&at)?;
    cli.drive(&worktree, until.set(setting), at.json, None)
}

/// Prints what is set.
fn tell(cli: &mut Cli<'_>, at: &At, which: Which) -> Result<ExitCode> {
    let worktree = cli.worktree(at)?;
    let mut told = cli.ask(&worktree, DeviceVerb::Settings {})?;
    if told.outcome == DeviceOutcome::Done {
        say(&mut told, which, at.json);
    }
    match at.json {
        true => println!("{}", serde_json::to_string(&told)?),
        false => {
            let code = report::code(told.outcome);
            // A refusal is marked as an action's is.
            let mark = if code == 0 {
                String::new()
            } else {
                report::mark(code)
            };
            print!("{mark}{}", report::text(&told));
        }
    }
    Ok(report::code(told.outcome).into())
}

/// Says in words what is set, except with `json`, which has it in a field.
fn say(told: &mut DeviceReport, which: Which, json: bool) {
    let set = told.settings.clone().unwrap_or_default();
    let is = match which {
        Which::Appearance => (set.appearance).map(|a| format!("The appearance is {}", a.name())),
        Which::TextSize => set.text_size.map(|size| {
            let sizes = DEVICE_TEXT_SIZES.join(", ");
            format!("The text size is {size}. There are, smallest first: {sizes}")
        }),
        Which::Location => Some(match set.location {
            Some(place) => format!("The location is set to {place}"),
            None => "No location is set".to_owned(),
        }),
    };
    if is.is_none() {
        told.outcome = DeviceOutcome::NotDone;
    } else if json {
        return;
    }
    let is = is.unwrap_or_else(|| "The device doesn't say now".to_owned());
    // What the user changed meanwhile is told only once.
    told.message = match told.message.as_str() {
        "" => is,
        also => format!("{is}. {also}"),
    };
}

fn services() -> String {
    let mut out = "chasm device permission allow|deny|ask SERVICE BUNDLE\n\
                   chasm device permission BUNDLE    how each stands for the app\n"
        .to_owned();
    for (name, what) in DEVICE_SERVICES {
        out += &format!("  {name:<16} {what}\n");
    }
    out + "Notifications have no switch: have the app ask, and tap iOS's answer. \
           `chasm device reset BUNDLE` has it ask again.\n"
}
