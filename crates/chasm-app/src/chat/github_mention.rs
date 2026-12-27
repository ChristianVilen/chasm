//! Issues and pull requests a prompt refers to: how a mention's chip shows,
//! and what the `#` list knows of them. chasmd tells what it last read at
//! once; a number or words it doesn't have are looked for on GitHub, which
//! [`Items`] keeps from happening often.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use chasm_model::GithubMention;
use chasm_protocol::{GithubReference, ProjectId};
use chasm_ui::inline_text::Segment;
use gpui::{App, Global};

use super::file_mention::{self, Look};
use crate::icons::Icon;

/// Longest title a chip shows whole; a longer one loses its end.
const NAME_MAX: usize = 40;

pub fn icon(pr: bool) -> Icon {
    if pr { Icon::Pr } else { Icon::Issue }
}

pub fn look(mention: &GithubMention) -> Look {
    let number = format!("#{}", mention.number);
    let (name, parent) = match mention.title.as_str() {
        "" => (number, None),
        title => (chasm_model::shorten(title, NAME_MAX), Some(number)),
    };
    Look {
        icon: icon(mention.pr),
        name,
        parent,
        tip: format!(
            "{} {} in {}",
            mention.kind(),
            mention.name(),
            mention.repo()
        ),
        missing: false,
    }
}

/// A mention as a sent prompt's segments: a chip that opens the item's
/// page, as the sidebar's list does.
pub fn segments(mention: &GithubMention, zoom: f32) -> Vec<Segment> {
    let url = mention.url.clone();
    file_mention::segments(
        &look(mention),
        zoom,
        Box::new(move |_, cx| crate::dev_control::open_url(&url, cx)),
        None,
    )
}

/// How long typing rests before GitHub is asked.
const SETTLE: Duration = Duration::from_millis(300);
/// Between two searches by title: GitHub takes 30 a minute.
const PACE: Duration = Duration::from_secs(2);
/// How long an answer stands.
const FRESH: Duration = Duration::from_secs(60);
/// How long a project isn't searched after GitHub couldn't be asked, as
/// offline, signed out or over its limit.
const PAUSE: Duration = Duration::from_secs(60);

/// What to do for a number or words the list doesn't have.
pub enum Lookup {
    /// GitHub found these a moment ago.
    Known(Vec<GithubReference>),
    /// Ask once this has passed.
    Ask(Duration),
    No,
}

/// The issues and pull requests chats were told of, for every chat.
#[derive(Default)]
pub struct Items {
    /// The open ones chasmd last told of.
    open: HashMap<ProjectId, Vec<GithubReference>>,
    found: HashMap<(ProjectId, String), (Instant, Vec<GithubReference>)>,
    searched: Option<Instant>,
    failed: HashMap<ProjectId, Instant>,
}

impl Global for Items {}

impl Items {
    pub fn open(project: &ProjectId, cx: &App) -> Vec<GithubReference> {
        let items = cx.try_global::<Self>();
        items
            .and_then(|i| i.open.get(project).cloned())
            .unwrap_or_default()
    }

    /// How to look for `find` in `project`.
    pub fn lookup(project: &ProjectId, find: &str, cx: &mut App) -> Lookup {
        let now = cx.background_executor().now();
        let items = cx.default_global::<Self>();
        let within = |at: Instant, d| now.saturating_duration_since(at) < d;
        items.found.retain(|_, (at, _)| within(*at, FRESH));
        items.failed.retain(|_, at| within(*at, PAUSE));
        if let Some((_, found)) = items.found.get(&(project.clone(), find.to_owned())) {
            return Lookup::Known(found.clone());
        }
        if items.failed.contains_key(project) {
            return Lookup::No;
        }
        let paced = match items.searched {
            Some(at) if !is_number(find) => (at + PACE).saturating_duration_since(now),
            _ => Duration::ZERO,
        };
        Lookup::Ask(paced.max(SETTLE))
    }

    /// Notes that GitHub is asked for `find` now.
    pub fn asking(find: &str, cx: &mut App) {
        let now = cx.background_executor().now();
        if !is_number(find) {
            cx.default_global::<Self>().searched = Some(now);
        }
    }

    /// Takes chasmd's answer: the open items, or with `find` what GitHub
    /// found; `None` if it couldn't be asked.
    pub fn told(
        project: &ProjectId,
        find: Option<&str>,
        answer: Option<&[GithubReference]>,
        cx: &mut App,
    ) {
        let now = cx.background_executor().now();
        let items = cx.default_global::<Self>();
        match (find, answer) {
            (None, Some(open)) => {
                items.open.insert(project.clone(), open.to_vec());
            }
            (Some(find), Some(found)) => {
                let key = (project.clone(), find.to_owned());
                items.found.insert(key, (now, found.to_vec()));
            }
            (Some(_), None) => {
                items.failed.insert(project.clone(), now);
            }
            (None, None) => {}
        }
    }
}

fn is_number(find: &str) -> bool {
    find.bytes().all(|b| b.is_ascii_digit())
}
