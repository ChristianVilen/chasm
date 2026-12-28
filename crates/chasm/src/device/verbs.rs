//! The commands that look at a device and act on it.

use std::io::{self, Read};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use chasm_protocol::{
    DeviceExpect, DeviceInput, DeviceOutcome, DevicePicture, DeviceReport, DeviceSetting,
    DeviceSide, DeviceText, DeviceTurn, DeviceUse, DeviceVerb, WorktreeRef, ctl,
};

use super::{At, Cli, report};

/// A secret longer than this is a file named by mistake.
const MAX_TYPED: u64 = 64 << 10;

#[derive(clap::Subcommand)]
pub enum Verb {
    /// Show what is on the screen, each element with a reference such as
    /// e12 that other commands take. Only what a person could see is listed.
    #[command(display_order = 1)]
    Look {
        /// Only this element, with all that is in it: a reference or its text
        target: Option<String>,
        /// Every element, also those outside the screen, with places and
        /// identifiers
        #[arg(long)]
        all: bool,
        /// With the file and line in the project that each comes from
        #[arg(long)]
        source: bool,
        #[command(flatten)]
        at: At,
    },
    /// Show which code made an element, and how sure that is
    #[command(display_order = 1)]
    Source {
        /// A reference (e12), the element's exact text, or a place (120,340)
        target: String,
        #[command(flatten)]
        at: At,
    },
    /// Save a picture of the screen, one pixel for each point that
    /// `tap X,Y` takes
    #[command(display_order = 1)]
    Screenshot {
        /// Where to save the PNG. Defaults to a new temporary file.
        file: Option<PathBuf>,
        /// Keep every pixel of the screen instead
        #[arg(long)]
        full: bool,
        #[command(flatten)]
        at: At,
    },
    /// Show what was logged, and crashes, since your last action began
    #[command(display_order = 1)]
    Logs {
        /// From this place on, as an earlier `logs` printed it. 0 for all.
        #[arg(long, value_name = "MARK")]
        since: Option<u64>,
        /// Only lines with this text in them
        #[arg(long, value_name = "TEXT")]
        find: Option<String>,
        /// How many lines at most, the latest
        #[arg(long, default_value_t = 40)]
        lines: u32,
        #[command(flatten)]
        at: At,
    },
    /// Tap an element
    #[command(display_order = 1)]
    Tap {
        /// A reference (e12), the element's exact text, or a place (120,340)
        target: String,
        /// Hold the finger down this long, in milliseconds
        #[arg(long, value_name = "MS")]
        hold: Option<u32>,
        /// Tap twice, as one double tap
        #[arg(long, conflicts_with = "hold")]
        twice: bool,
        #[command(flatten)]
        until: Until,
        #[command(flatten)]
        at: At,
    },
    /// Drag a finger from one element or place to another, as to move a
    /// slider, a row or a card. It stops before it is lifted, so nothing
    /// flies on.
    #[command(display_order = 1)]
    Drag {
        /// Where to begin: a reference (e12), the element's exact text, or a
        /// place (120,340). A slider is taken by its thumb.
        from: String,
        /// Where to go: the same, or a share of the slider (75%)
        to: String,
        /// Rest this long before going, in milliseconds. About 700 picks up
        /// a row to reorder it, or a card.
        #[arg(long, value_name = "MS", value_parser = clap::value_parser!(u32).range(..=10_000))]
        hold: Option<u32>,
        #[command(flatten)]
        until: Until,
        #[command(flatten)]
        at: At,
    },
    /// Zoom with two fingers: 2 for twice as large, 0.5 for half
    #[command(display_order = 1)]
    Pinch {
        /// A reference (e12), the element's exact text, or a place (120,340)
        target: String,
        /// How much larger, from 0.1 to 10
        #[arg(value_parser = percent)]
        scale: u32,
        #[command(flatten)]
        until: Until,
        #[command(flatten)]
        at: At,
    },
    /// Type into a field, in place of what it holds
    #[command(display_order = 1)]
    Type {
        /// The field: a reference (e12), its exact label, or a place (120,340)
        target: String,
        /// The text
        #[arg(required_unless_present = "from", conflicts_with = "from")]
        text: Option<String>,
        /// Type a secret from this file, or from stdin with -. It isn't
        /// recorded or shown.
        #[arg(long, value_name = "FILE")]
        from: Option<PathBuf>,
        /// Keep what the field holds and type after it
        #[arg(long)]
        append: bool,
        #[command(flatten)]
        until: Until,
        #[command(flatten)]
        at: At,
    },
    /// Press a key or a button of the device: enter, escape, backspace,
    /// cmd+a, home, lock, volume-up, or keyboard, which shows or hides the
    /// on-screen keyboard
    #[command(display_order = 1)]
    Press {
        key: String,
        #[command(flatten)]
        until: Until,
        #[command(flatten)]
        at: At,
    },
    /// Scroll most of a screen towards what lies further down, up, left or
    /// right
    #[command(display_order = 1)]
    Scroll {
        to: Side,
        /// The list or area to scroll. Defaults to the largest.
        #[arg(long, value_name = "TARGET")]
        on: Option<String>,
        /// Go on until this text is on the screen, or the end
        #[arg(long, value_name = "TEXT", conflicts_with_all = ["expect", "expect_gone"])]
        until: Option<String>,
        #[command(flatten)]
        then: Until,
        #[command(flatten)]
        at: At,
    },
    /// Swipe a finger up, down, left or right, as to show a row's buttons
    #[command(display_order = 1)]
    Swipe {
        to: Side,
        /// The element to swipe across. Defaults to the screen.
        #[arg(long, value_name = "TARGET")]
        on: Option<String>,
        #[command(flatten)]
        until: Until,
        #[command(flatten)]
        at: At,
    },
    /// Go back in the app: its back button, or a swipe from the left edge
    #[command(display_order = 1)]
    Back {
        #[command(flatten)]
        until: Until,
        #[command(flatten)]
        at: At,
    },
    /// Go to the home screen
    #[command(display_order = 1)]
    Home {
        #[command(flatten)]
        until: Until,
        #[command(flatten)]
        at: At,
    },
    /// Turn the device
    #[command(display_order = 1)]
    Rotate {
        to: Turn,
        #[command(flatten)]
        until: Until,
        #[command(flatten)]
        at: At,
    },
    /// Open a URL, such as one of the app's own scheme
    #[command(display_order = 1)]
    OpenUrl {
        /// The link, such as https://example.com or myapp://page
        url: String,
        #[command(flatten)]
        until: Until,
        #[command(flatten)]
        at: At,
    },
    /// Wait until something appears or is gone, or the screen settles
    #[command(display_order = 1)]
    Wait {
        #[command(flatten)]
        until: Until,
        #[command(flatten)]
        at: At,
    },
    /// Ask the user for control they took. The answer comes as a prompt, so
    /// end your turn instead of waiting.
    #[command(display_order = 1)]
    Ask {
        /// What you need it for, for the user to read
        why: String,
        #[command(flatten)]
        at: At,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
pub enum Side {
    Up,
    Down,
    Left,
    Right,
}

impl From<Side> for DeviceSide {
    fn from(side: Side) -> Self {
        match side {
            Side::Up => Self::Up,
            Side::Down => Self::Down,
            Side::Left => Self::Left,
            Side::Right => Self::Right,
        }
    }
}

#[derive(Clone, Copy, clap::ValueEnum)]
pub enum Turn {
    Portrait,
    PortraitUpsideDown,
    LandscapeLeft,
    LandscapeRight,
}

impl From<Turn> for DeviceTurn {
    fn from(turn: Turn) -> Self {
        match turn {
            Turn::Portrait => Self::Portrait,
            Turn::PortraitUpsideDown => Self::PortraitUpsideDown,
            Turn::LandscapeLeft => Self::LandscapeLeft,
            Turn::LandscapeRight => Self::LandscapeRight,
        }
    }
}

/// What an action is to lead to.
#[derive(clap::Args)]
pub struct Until {
    /// Wait until this text is on the screen, and say whether it came
    #[arg(long, value_name = "TEXT")]
    expect: Option<String>,
    /// Wait until this text is gone from the screen
    #[arg(long, value_name = "TEXT", conflicts_with = "expect")]
    expect_gone: Option<String>,
    /// How long to wait at most, in seconds, up to 120
    #[arg(long, value_name = "SECONDS", default_value_t = 10,
          value_parser = clap::value_parser!(u32).range(1..=120))]
    limit: u32,
}

impl Until {
    pub fn act(self, input: DeviceInput) -> DeviceVerb {
        DeviceVerb::Act {
            input,
            limit_ms: Some(self.limit * 1000),
            expect: self.what(),
        }
    }

    pub fn set(self, setting: DeviceSetting) -> DeviceVerb {
        DeviceVerb::Set {
            setting,
            limit_ms: Some(self.limit * 1000),
            expect: self.what(),
        }
    }

    /// Refuses to wait where nothing is done that it could be for.
    pub fn is_none(&self) -> Result<()> {
        if self.expect.is_some() || self.expect_gone.is_some() {
            bail!("only a change can be waited for: say what to set");
        }
        Ok(())
    }

    fn what(self) -> Option<DeviceExpect> {
        let gone = self.expect_gone.map(DeviceExpect::Disappears);
        self.expect.map(DeviceExpect::Appears).or(gone)
    }
}

/// A pinch's scale in percent.
fn percent(scale: &str) -> Result<u32, String> {
    let scale: f64 = scale.parse().map_err(|_| "it isn't a number".to_owned())?;
    if !(0.1..=10.0).contains(&scale) {
        return Err("it goes from 0.1 to 10".to_owned());
    }
    match (scale * 100.0).round() as u32 {
        100 => Err("1 changes nothing: 2 zooms in, 0.5 zooms out".to_owned()),
        percent => Ok(percent),
    }
}

/// The secret in a file, or on stdin for `-`, without the line break most
/// end in.
fn secret(from: &PathBuf) -> Result<String> {
    let mut text = String::new();
    let read = if from.as_os_str() == "-" {
        io::stdin().take(MAX_TYPED).read_to_string(&mut text)
    } else {
        std::fs::File::open(from).and_then(|f| f.take(MAX_TYPED).read_to_string(&mut text))
    };
    read.with_context(|| format!("cannot read {}", from.display()))?;
    let text = text.strip_suffix('\n').unwrap_or(&text);
    let text = text.strip_suffix('\r').unwrap_or(text);
    if text.is_empty() {
        bail!("{} is empty, so nothing was typed", from.display());
    }
    Ok(text.to_owned())
}

pub fn run(cli: &mut Cli<'_>, verb: Verb) -> Result<ExitCode> {
    let mut picture = None;
    let (at, verb) = match verb {
        Verb::Look {
            target,
            all,
            source,
            at,
        } => {
            let of = target;
            (at, DeviceVerb::Look { of, all, source })
        }
        Verb::Source { target, at } => (at, DeviceVerb::Source { of: target }),
        Verb::Screenshot { file, full, at } => {
            picture = Some(Picture { file, full });
            (at, DeviceVerb::Screenshot {})
        }
        Verb::Logs {
            since,
            find,
            lines,
            at,
        } => (at, DeviceVerb::Logs { since, find, lines }),
        Verb::Tap {
            target,
            hold,
            twice,
            until,
            at,
        } => {
            let input = DeviceInput::Tap {
                on: target,
                hold_ms: hold,
                twice,
            };
            (at, until.act(input))
        }
        Verb::Drag {
            from,
            to,
            hold,
            until,
            at,
        } => {
            let input = DeviceInput::Drag {
                from,
                to,
                hold_ms: hold,
            };
            (at, until.act(input))
        }
        Verb::Pinch {
            target,
            scale,
            until,
            at,
        } => {
            let input = DeviceInput::Pinch {
                on: target,
                percent: scale,
            };
            (at, until.act(input))
        }
        Verb::Type {
            target,
            text,
            from,
            append,
            until,
            at,
        } => {
            let secret = from.as_ref().map(secret).transpose()?;
            let input = DeviceInput::Type {
                into: target,
                secret: secret.is_some(),
                text: DeviceText(secret.or(text).unwrap_or_default()),
                append,
            };
            (at, until.act(input))
        }
        Verb::Press { key, until, at } => (at, until.act(DeviceInput::Press { key })),
        Verb::Scroll {
            to,
            on,
            until,
            then,
            at,
        } => {
            let to = to.into();
            (at, then.act(DeviceInput::Scroll { to, on, until }))
        }
        Verb::Swipe { to, on, until, at } => {
            let to = to.into();
            (at, until.act(DeviceInput::Swipe { to, on }))
        }
        Verb::Back { until, at } => (at, until.act(DeviceInput::Back {})),
        Verb::Home { until, at } => {
            let key = "home".to_owned();
            (at, until.act(DeviceInput::Press { key }))
        }
        Verb::Rotate { to, until, at } => {
            let to = to.into();
            (at, until.act(DeviceInput::Rotate { to }))
        }
        Verb::OpenUrl { url, until, at } => (at, until.act(DeviceInput::OpenUrl { url })),
        Verb::Wait { until, at } => (at, until.act(DeviceInput::Wait {})),
        Verb::Ask { why, at } => (at, DeviceVerb::Ask { why }),
    };
    let worktree = cli.worktree(&at)?;
    cli.drive(&worktree, verb, at.json, picture)
}

pub struct Picture {
    file: Option<PathBuf>,
    full: bool,
}

impl Cli<'_> {
    /// Asks, prints the answer, and exits with what it means.
    pub(super) fn drive(
        &mut self,
        worktree: &WorktreeRef,
        verb: DeviceVerb,
        json: bool,
        picture: Option<Picture>,
    ) -> Result<ExitCode> {
        let looks = matches!(verb, DeviceVerb::Look { .. } | DeviceVerb::Screenshot {});
        let seen = looks || verb.acts();
        let mut told = self.ask(worktree, verb)?;
        let code = report::code(told.outcome);
        let mut mark = if (seen || code != 0) && !json {
            report::mark(code)
        } else {
            String::new()
        };
        if let (Some(asked), Some(taken)) = (picture, &mut told.picture) {
            let (points, full) = (taken.size[0], asked.full);
            save(taken, asked)?;
            let about = about(taken.size, points, full);
            told.message = pictured(
                &taken.file,
                &std::mem::take(&mut mark),
                &about,
                &told.message,
            );
        }
        if json {
            println!("{}", serde_json::to_string(&told)?);
        } else {
            // Before the line that says how the command went.
            print!("{}{mark}{}", report::set_up(&told), report::text(&told));
        }
        Ok(code.into())
    }

    /// Asks chasmd and gives its answer.
    pub(super) fn ask(&mut self, worktree: &WorktreeRef, verb: DeviceVerb) -> Result<DeviceReport> {
        let acts = verb.acts();
        let request = ctl::Request::Device(Box::new(DeviceUse {
            worktree: Some(worktree.clone()),
            from: crate::agent::me(),
            by_hand: false,
            verb,
        }));
        let mut session = chasm_client::ctl::Session::connect(self.paths)?;
        let mut told = match session.request(&request) {
            Ok(ctl::Response::Device(report)) => *report,
            Ok(ctl::Response::Error(e)) => bail!("{e}"),
            Ok(other) => bail!(crate::unexpected("device", other)),
            Err(e) if acts => lost(&e),
            Err(e) => return Err(e).context("cannot reach chasmd"),
        };
        told.message = self.named(told.message);
        told.next = self.named(told.next);
        Ok(told)
    }
}

/// The answer to an action whose own didn't arrive.
fn lost(e: &io::Error) -> DeviceReport {
    DeviceReport {
        outcome: DeviceOutcome::Unsure,
        message: format!("Chasm went away before it answered ({e}), so the action may be done."),
        next: "Look before you repeat it: `chasm device look`".to_owned(),
        expected: None,
        errors: Vec::new(),
        changes: None,
        screen: None,
        logs: None,
        picture: None,
        sources: Vec::new(),
        inspection: None,
        settings: None,
        data: None,
        permissions: Vec::new(),
        left_out: Vec::new(),
    }
}

/// What is printed of a picture: its path, alone on its line for scripts to
/// take, what it is, and what chasmd `said`, which it says only once.
fn pictured(file: &str, mark: &str, about: &str, said: &str) -> String {
    format!("{file}\n{mark}{about} {said}")
        .trim_end()
        .to_owned()
}

/// What is said of a picture of `w` by `h` pixels, `points` wide.
fn about([w, h]: [i32; 2], points: i32, full: bool) -> String {
    let scale = f64::from(w) / f64::from(points.max(1));
    let scale = if scale == 1.0 {
        "one pixel a point, as `tap X,Y` takes".to_owned()
    } else {
        format!("{scale} pixels a point; `tap X,Y` takes points")
    };
    let sharper = match full {
        true => "",
        false => " To show it to the user, take it with `--full`.",
    };
    format!("Screenshot, {w}x{h}, {scale}.{sharper}")
}

/// Saves the picture where it was asked for, by default with one pixel a
/// point.
fn save(taken: &mut DevicePicture, asked: Picture) -> Result<()> {
    let image = image::open(&taken.file).context("cannot read the picture")?;
    // The picture is the authority on which way the screen is turned.
    let [w, h] = taken.size.map(|side| side.max(1) as u32);
    let (w, h) = if (image.width() > image.height()) == (w > h) {
        (w, h)
    } else {
        (h, w)
    };
    let image = if asked.full {
        image
    } else {
        image.resize_exact(w, h, image::imageops::FilterType::Triangle)
    };
    let file = match asked.file {
        Some(file) => std::path::absolute(file)?,
        None => {
            let name = format!("chasm-device-{}.png", ulid::Ulid::generate());
            std::env::temp_dir().join(name)
        }
    };
    image
        .save_with_format(&file, image::ImageFormat::Png)
        .with_context(|| format!("cannot write {}", file.display()))?;
    taken.size = [image.width() as i32, image.height() as i32];
    taken.file = file.display().to_string();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pinch_that_does_nothing_or_too_much_is_refused() {
        assert_eq!(percent("2"), Ok(200));
        assert_eq!(percent("0.5"), Ok(50));
        for wrong in ["1", "0", "-2", "11", "nan", "inf", "two"] {
            assert!(percent(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_picture_drops_nothing_that_chasmd_said() {
        let told = pictured(
            "/x.png",
            "[device] ",
            "Screenshot.",
            "The user set it to dark.",
        );
        assert_eq!(
            told,
            "/x.png\n[device] Screenshot. The user set it to dark."
        );
        assert_eq!(
            pictured("/x.png", "", "Screenshot.", ""),
            "/x.png\nScreenshot."
        );
    }

    #[test]
    fn a_small_picture_says_how_to_take_one_for_the_user() {
        let small = about([402, 874], 402, false);
        assert_eq!(
            small,
            "Screenshot, 402x874, one pixel a point, as `tap X,Y` takes. To show it to the \
             user, take it with `--full`."
        );
        let full = about([1206, 2622], 402, true);
        assert_eq!(
            full,
            "Screenshot, 1206x2622, 3 pixels a point; `tap X,Y` takes points."
        );
    }
}
