//! Ask the running app to show a local preview beside a chat, and read or
//! act on the page it shows.

use std::path::PathBuf;

use anyhow::{Context, Result};
use chasm_core::channel::ChannelPaths;
use chasm_core::pictures;
use chasm_model::SessionId;
use chasm_protocol::{
    BrowserCall, BrowserCommand, BrowserReply, BrowserUrl, OpenBrowser, PageSight, PageSize,
    PageTheme, ctl,
};

#[derive(clap::Subcommand)]
pub enum Command {
    /// Open or reuse a chat's browser split. With no URL, show the current
    /// page or the list of local dev servers. Other chats keep their focus.
    /// Example: chasm browser open 5173 --agent feature-x/2 --split left
    Open {
        /// A local HTTP(S) URL, localhost:PORT or a port number
        url: Option<String>,
        #[command(flatten)]
        target: Target,
        /// Place the browser relative to the chat. Defaults to right for
        /// a new split and keeps an existing split on its current side.
        #[arg(long, value_enum)]
        split: Option<crate::Split>,
    },
    /// Print the page as an outline of its visible elements. Elements you
    /// can act on get a reference such as [ref=e4] for click, fill and
    /// press, which names that element while it stays on the page. A
    /// reload or navigation ends every reference.
    Snapshot {
        #[command(flatten)]
        target: Target,
    },
    /// Save the visible part of the page as a PNG and print its path. The
    /// chat needn't be in view, and nothing changes on the user's screen.
    /// Example: chasm browser screenshot /tmp/phone.png --size 390x844
    Screenshot {
        /// Where to write the PNG. Defaults to a new temporary file.
        path: Option<PathBuf>,
        /// Lay the page out at this size in CSS pixels first, such as
        /// 390x844. It keeps the size until the user views it. Defaults to
        /// the size it has. A page in view can't change its size.
        #[arg(long, value_name = "WIDTHxHEIGHT")]
        size: Option<PageSize>,
        /// Have the page see light or dark as the user's preference first.
        /// It keeps it until the user views it. Defaults to what it has. A
        /// page in view can't change its theme.
        #[arg(long, value_enum)]
        theme: Option<Theme>,
        #[command(flatten)]
        target: Target,
    },
    /// Click an element, given as a snapshot reference or a CSS selector.
    Click {
        element: String,
        #[command(flatten)]
        target: Target,
    },
    /// Replace the text of an input, text area or editable element, or
    /// choose a select's option by its value or label.
    #[command(visible_alias = "type")]
    Fill {
        element: String,
        text: String,
        #[command(flatten)]
        target: Target,
    },
    /// Press a key or chord, such as Enter, Escape, Shift+Tab or a, on an
    /// element or else the focused one. The page gets the key events;
    /// chasm adds what Enter, Space, Tab, Backspace, Delete and typed
    /// characters do, and Enter in a form field submits it.
    Press {
        key: String,
        /// The element: a snapshot reference or a CSS selector
        #[arg(long = "on", value_name = "ELEMENT")]
        element: Option<String>,
        #[command(flatten)]
        target: Target,
    },
    /// Wait until the page shows something, or no longer does. It returns
    /// as soon as that holds, also if it does already, and goes on waiting
    /// while the page navigates or reloads.
    ///
    /// Something shows if a user would see it by scrolling. It has a size,
    /// and neither it nor what it is in is display: none, visibility:
    /// hidden, fully transparent or folded to no height. Text matches in any
    /// case, with any white space between words, also where it is split over
    /// elements, and as the value or placeholder of a field. Open shadow
    /// roots and same-origin iframes count. A selector matches within the
    /// page, one shadow root or one iframe, never across them. Not looked
    /// at: closed shadow roots, other origins' iframes, text in CSS, images
    /// or a canvas, and whether something else lies on top.
    /// Example: chasm browser wait --expect-gone "Loading" --limit 60
    Wait {
        /// The element that is to show: a CSS selector or a snapshot
        /// reference
        #[arg(
            required_unless_present_any = ["expect", "expect_gone"],
            conflicts_with_all = ["expect", "expect_gone"]
        )]
        element: Option<String>,
        /// Wait until it is gone instead, such as a spinner
        #[arg(long)]
        gone: bool,
        /// Wait until this text is on the page
        #[arg(long, value_name = "TEXT")]
        expect: Option<String>,
        /// Wait until this text is gone from the page
        #[arg(long, value_name = "TEXT", conflicts_with = "expect")]
        expect_gone: Option<String>,
        /// How long to wait at most, in seconds, up to 120
        #[arg(long, value_name = "SECONDS", default_value_t = 10,
              value_parser = clap::value_parser!(u32).range(1..=120))]
        limit: u32,
        #[command(flatten)]
        target: Target,
    },
    /// Run JavaScript in the page and print its value as JSON. Give an
    /// expression, or statements whose last line is the value or that
    /// `return` it; await works. What the code logs to the console goes
    /// to stderr. Use - to read the code from stdin.
    /// Example: chasm browser eval 'const r = await fetch("/api"); r.status'
    Eval {
        code: String,
        #[command(flatten)]
        target: Target,
    },
    /// Print the console messages and uncaught errors since the page
    /// loaded.
    Console {
        /// Forget the printed messages, so the next read shows only newer
        /// ones
        #[arg(long)]
        clear: bool,
        #[command(flatten)]
        target: Target,
    },
    /// Reload the page and wait for it to load.
    Reload {
        #[command(flatten)]
        target: Target,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
pub enum Theme {
    Light,
    Dark,
}

impl From<Theme> for PageTheme {
    fn from(theme: Theme) -> Self {
        match theme {
            Theme::Light => Self::Light,
            Theme::Dark => Self::Dark,
        }
    }
}

#[derive(clap::Args)]
pub struct Target {
    /// Target chat by address from `chasm agent list` or session ID.
    /// Defaults to the calling agent (CHASM_SESSION).
    #[arg(long)]
    agent: Option<String>,
}

impl Target {
    fn session(&self, paths: &ChannelPaths) -> Result<SessionId> {
        match self.agent.as_deref() {
            Some(target) => Ok(crate::agent::Ctx::connect(paths)?.resolve(target)?.id()),
            None => crate::agent::me().context(
                "choose a chat with --agent <address> from `chasm agent list`, e.g. chasm browser snapshot --agent feature-x",
            ),
        }
    }
}

fn destination(input: String) -> Result<BrowserUrl> {
    let url = if input.bytes().all(|b| b.is_ascii_digit()) {
        let port = input
            .parse::<u16>()
            .context("expected a port from 1 to 65535")?;
        format!("http://localhost:{port}")
    } else if input.contains("://") {
        input
    } else {
        format!("http://{input}")
    };
    BrowserUrl::try_from(url).map_err(anyhow::Error::msg)
}

pub fn run(paths: &ChannelPaths, command: Command) -> Result<()> {
    let (target, command) = match command {
        Command::Open { url, target, split } => return open(paths, url, target, split),
        Command::Snapshot { target } => (target, BrowserCommand::Snapshot {}),
        Command::Screenshot {
            path,
            size,
            theme,
            target,
        } => {
            let theme = theme.map(Into::into);
            return screenshot(
                paths,
                path,
                BrowserCommand::Screenshot { size, theme },
                target,
            );
        }
        Command::Click { element, target } => (target, BrowserCommand::Click { target: element }),
        Command::Fill {
            element,
            text,
            target,
        } => (
            target,
            BrowserCommand::Fill {
                target: element,
                text,
            },
        ),
        Command::Press {
            key,
            element,
            target,
        } => (
            target,
            BrowserCommand::Press {
                target: element,
                key,
            },
        ),
        Command::Wait {
            element,
            gone,
            expect,
            expect_gone,
            limit,
            target,
        } => {
            let gone = gone || expect_gone.is_some();
            let what = match (element, expect.or(expect_gone)) {
                (Some(target), _) => PageSight::Element { target },
                (None, text) => PageSight::Text {
                    text: text.unwrap_or_default(),
                },
            };
            let limit_ms = limit * 1000;
            let wait = BrowserCommand::Wait {
                what,
                gone,
                limit_ms,
            };
            (target, wait)
        }
        Command::Eval { code, target } => {
            let expression = if code == "-" {
                std::io::read_to_string(std::io::stdin()).context("cannot read stdin")?
            } else {
                code
            };
            (target, BrowserCommand::Eval { expression })
        }
        Command::Console { clear, target } => (target, BrowserCommand::Console { clear }),
        Command::Reload { target } => (target, BrowserCommand::Reload {}),
    };
    let reply = call(paths, &target, command)?;
    if !reply.log.is_empty() {
        eprintln!("{}", reply.log);
    }
    println!("{}", reply.text);
    Ok(())
}

/// The page's answer to `command` on `target`'s browser.
fn call(paths: &ChannelPaths, target: &Target, command: BrowserCommand) -> Result<BrowserReply> {
    let session = target.session(paths)?;
    let call = BrowserCall { session, command };
    match crate::request(paths, ctl::Request::Browser(call))? {
        ctl::Response::Browser(reply) => Ok(reply),
        other => Err(crate::unexpected("browser call", other)),
    }
}

/// Has `command` capture the page into a new temporary PNG, moved to `path` if one was
/// given, and prints where it is.
fn screenshot(
    paths: &ChannelPaths,
    path: Option<PathBuf>,
    command: BrowserCommand,
    target: Target,
) -> Result<()> {
    let reply = call(paths, &target, command)?;
    let taken = match reply.picture {
        Some(id) => received(paths, &id).context("cannot save the screenshot")?,
        // The app wrote it, on this machine.
        None => PathBuf::from(reply.text),
    };
    let Some(path) = path else {
        println!("{}", taken.display());
        return Ok(());
    };
    // A rename can't cross file systems; a copy can.
    if std::fs::rename(&taken, &path).is_err() {
        std::fs::copy(&taken, &path).with_context(|| {
            format!(
                "cannot write {}; the screenshot is at {}",
                path.display(),
                taken.display()
            )
        })?;
        let _ = std::fs::remove_file(&taken);
    }
    println!("{}", path.display());
    Ok(())
}

/// Writes the picture `id`, which an app on another machine sent here, to
/// a new temporary file.
fn received(paths: &ChannelPaths, id: &str) -> std::io::Result<PathBuf> {
    let bytes = pictures::take(paths, id)?;
    pictures::sweep_temporary();
    pictures::new_png(&bytes)
}

fn open(
    paths: &ChannelPaths,
    url: Option<String>,
    target: Target,
    split: Option<crate::Split>,
) -> Result<()> {
    let url = url.map(destination).transpose()?;
    let session = target.session(paths)?;
    let open = OpenBrowser {
        session,
        split: split.map(Into::into),
        url,
        call: None,
    };
    let requested = |session: SessionId, agent: Option<String>| {
        let target = agent.unwrap_or_else(|| session.to_string());
        println!("Requested a browser split for {target}. It appears when you view that chat.");
    };
    match crate::request(paths, ctl::Request::OpenBrowser(open))? {
        ctl::Response::BrowserRequested => {
            requested(session, target.agent);
            Ok(())
        }
        ctl::Response::BrowserUnconfirmed => {
            requested(session, target.agent);
            println!(
                "The Chasm app didn't confirm it, as an older app doesn't. Run `chasm browser \
                 snapshot` to see whether the page opened."
            );
            Ok(())
        }
        other => Err(crate::unexpected("browser request", other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_destinations_are_local() {
        for (input, url) in [
            ("5173", "http://localhost:5173/"),
            ("127.0.0.1:8080/a", "http://127.0.0.1:8080/a"),
            ("https://[::1]:8000/?x=1#b", "https://[::1]:8000/?x=1#b"),
        ] {
            let dest = destination(input.into()).unwrap();
            assert_eq!(dest.as_str(), url);
            assert!(!format!("{dest:?}").contains(url));
        }
        for input in [
            "",
            "0",
            "99999",
            "localhost.example",
            "https://localhost@evil.test",
            "http://user:pw@localhost",
            "https://example.test",
            "file:///tmp/test",
            "0.0.0.0:80",
        ] {
            assert!(destination(input.into()).is_err(), "{input}");
        }
    }
}
