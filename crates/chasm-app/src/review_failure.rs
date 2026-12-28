//! Why the review comments of a pull request couldn't be read, and what to
//! do about it, in words: in full for the changes panel, briefly for the
//! pull request's card.

use chasm_client::ConnState;
use chasm_protocol::{DaemonPhase, PullReview, Rejection, ReviewFailure};
use gpui::App;
use markup::{Block, Document, Span, SpanStyle};

use crate::hosts::{HostId, HostRegistry};
use crate::sync::SyncHub;

/// The server `host` as the user named it, where `gh` runs; `None` for this
/// machine, which needs no naming.
pub fn machine(host: &HostId, cx: &App) -> Option<String> {
    let hosts = HostRegistry::try_global(cx).filter(|_| !host.is_local())?;
    Some(hosts.read(cx).host_display_name(host).to_owned())
}

/// Why chasmd can't tell of the review comments now, if it can't: the
/// connection to it is down.
pub fn cut_off(hub: &SyncHub, cx: &App) -> Option<String> {
    let state = hub.state();
    (state.offline() && state.welcomed()).then(|| away(hub, cx))
}

/// That the app is cut off from the machine of `hub`, as the user would say
/// it: of this one they know nothing that Chasm connects to.
pub fn away(hub: &SyncHub, cx: &App) -> String {
    let state = hub.state();
    let over = matches!(
        state.conn(),
        ConnState::Incompatible(_) | ConnState::CrashLoop { .. }
    ) || matches!(state.phase(), Some(DaemonPhase::Failed { .. }));
    match machine(hub.host(), cx) {
        Some(name) => format!("{name} isn’t connected"),
        None if over => "Chasm needs a restart".to_owned(),
        None if state.welcomed() => "Chasm is reconnecting".to_owned(),
        None => "Chasm is still starting".to_owned(),
    }
}

/// Why chasmd refused, without a word of chasmd.
pub fn refusal(reason: &Rejection) -> String {
    match reason {
        Rejection::NotReady {} => "Chasm is still starting".to_owned(),
        Rejection::DaemonFailed {} => "Chasm needs a restart".to_owned(),
        Rejection::Unsupported {} => "this version of Chasm can’t do that".to_owned(),
        reason => crate::actions::draft::describe(reason),
    }
}

/// The command that mends `failure` of a pull request on `host`, by signing
/// in, if one does.
pub fn sign_in(failure: &ReviewFailure, host: Option<&str>) -> Option<String> {
    let (does, host) = match failure {
        ReviewFailure::SignedOut { host } => ("login", Some(host.as_str())),
        ReviewFailure::OrgSignIn { url: None } => ("refresh", host),
        _ => return None,
    };
    Some(match host.filter(|host| *host != "github.com") {
        None => format!("gh auth {does}"),
        Some(host) => {
            let host = chasm_core::text::shell_quote(host);
            format!("gh auth {does} --hostname {host}")
        }
    })
}

/// The time of day `ms` is. GitHub's limit is over within the hour, so it
/// needs no date.
fn time(ms: i64) -> String {
    use chrono::TimeZone as _;
    let at = chrono::Local.timestamp_millis_opt(ms).earliest();
    at.map_or_else(String::new, |at| at.format("%H:%M").to_string())
}

/// What happened, in a sentence with code between backticks. It fits the card.
fn briefly(failure: &ReviewFailure, machine: Option<&str>) -> String {
    let on = machine.map_or_else(String::new, |name| format!(" on {name}"));
    let from = machine.map_or_else(String::new, |name| format!(" from {name}"));
    match failure {
        ReviewFailure::NoGh {} => format!("GitHub’s `gh` isn’t installed{on}."),
        ReviewFailure::SignedOut { host } => {
            format!("`gh` is signed out of {host}{on}.")
        }
        ReviewFailure::NoAccess {} => {
            format!("The account `gh` uses{on} can’t see this repository.")
        }
        ReviewFailure::OrgSignIn { .. } => {
            format!("The organisation wants the account `gh` uses{on} to sign in.")
        }
        ReviewFailure::RateLimited { until_ms } => match until_ms {
            Some(until) => format!(
                "GitHub takes no more requests{from} until {}.",
                time(*until)
            ),
            None => format!("GitHub takes no more requests{from} for now."),
        },
        ReviewFailure::Offline {} => format!("GitHub can’t be reached{from}."),
        ReviewFailure::TooSlow {} => match machine {
            Some(name) => format!("GitHub took too long to answer {name}."),
            None => "GitHub took too long to answer.".to_owned(),
        },
        ReviewFailure::Other { message } => message.clone(),
    }
}

/// What the panel says after that.
fn more(failure: &ReviewFailure) -> &'static str {
    match failure {
        ReviewFailure::NoGh {} => {
            " Install it from cli.github.com, or add it to the `PATH`. Chasm reads the comments with it."
        }
        ReviewFailure::NoAccess {} => {
            " Ask for access, or switch to an account that has it with `gh auth switch`."
        }
        // A button or a link does it.
        ReviewFailure::SignedOut { .. } | ReviewFailure::OrgSignIn { .. } => "",
        ReviewFailure::RateLimited { .. }
        | ReviewFailure::Offline {}
        | ReviewFailure::TooSlow {} => " Chasm tries again by itself.",
        ReviewFailure::Other { .. } => "",
    }
}

/// [`briefly`], as the card shows it.
pub fn in_short(failure: &ReviewFailure, machine: Option<&str>) -> String {
    match failure {
        // Not ours to change.
        ReviewFailure::Other { message } => message.clone(),
        ReviewFailure::SignedOut { .. } => {
            let run = sign_in(failure, None).map(|run| format!(" Run {run}."));
            briefly(failure, machine).replace('`', "") + &run.unwrap_or_default()
        }
        _ => briefly(failure, machine).replace('`', ""),
    }
}

/// What the panel says of `review`, none of whose comments were ever read,
/// for `failure`.
pub fn in_full(review: &PullReview, failure: &ReviewFailure, machine: Option<&str>) -> Document {
    let mut spans = lead(review);
    match failure {
        ReviewFailure::Other { message } => spans.push(span(message, SpanStyle::default())),
        _ => {
            let says = briefly(failure, machine) + more(failure);
            for (at, part) in says.split('`').enumerate() {
                let code = at % 2 == 1;
                let style = SpanStyle {
                    code,
                    ..SpanStyle::default()
                };
                spans.push(span(part, style));
            }
        }
    }
    spans.extend(page(failure));
    paragraph(spans)
}

/// What the panel says of `review`, none of whose comments were ever read,
/// when chasmd can't tell of it for `why`.
pub fn told(review: &PullReview, why: &str) -> Document {
    let mut spans = lead(review);
    spans.push(span(&format!("{why}."), SpanStyle::default()));
    paragraph(spans)
}

/// What the panel says over comments that were read before `failure`, and the
/// rest of it for a tooltip.
pub fn aging(failure: &ReviewFailure, machine: Option<&str>) -> (Document, Option<String>) {
    let brief = briefly(failure, machine).replace('`', "");
    let (says, rest) = match failure {
        // It may be long.
        ReviewFailure::Other { message } => ("GitHub gave an error", Some(message.clone())),
        _ => {
            let more = more(failure).replace('`', "");
            let rest = (!more.is_empty()).then(|| brief.clone() + &more);
            (brief.trim_end_matches('.'), rest)
        }
    };
    let mut says = may_be_old(says);
    let page = page(failure);
    if !page.is_empty() {
        says.push('.');
    }
    let mut spans = vec![span(&says, SpanStyle::default())];
    spans.extend(page);
    (paragraph(spans), rest)
}

/// [`aging`], when chasmd can't tell of them for `why`.
pub fn aging_for(why: &str) -> Document {
    paragraph(vec![span(&may_be_old(why), SpanStyle::default())])
}

fn may_be_old(why: &str) -> String {
    let why = match why.strip_prefix("The ") {
        Some(rest) => format!("the {rest}"),
        None => why.to_owned(),
    };
    format!("May be out of date: {why}")
}

/// A link to where the user signs in, where GitHub names one.
fn page(failure: &ReviewFailure) -> Vec<Span> {
    let ReviewFailure::OrgSignIn { url: Some(url) } = failure else {
        return Vec::new();
    };
    let mut page = span("Sign in on GitHub", SpanStyle::default());
    page.link = Some(url.clone());
    vec![span(" ", SpanStyle::default()), page]
}

fn paragraph(spans: Vec<Span>) -> Document {
    Document {
        blocks: vec![Block::Paragraph(spans)],
    }
}

/// What a failure means for `review`, before why.
fn lead(review: &PullReview) -> Vec<Span> {
    let lead = match review.pull {
        None => "Can’t look for review comments.",
        Some(_) => "Can’t read the review comments.",
    };
    let strong = SpanStyle {
        strong: true,
        ..SpanStyle::default()
    };
    vec![span(lead, strong), span(" ", SpanStyle::default())]
}

fn span(text: &str, style: SpanStyle) -> Span {
    Span {
        text: text.to_owned(),
        style,
        link: None,
        image: None,
        picture: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_signs_in_unless_github_names_a_page() {
        let run = |failure: ReviewFailure, host| sign_in(&failure, host);
        let out = |host: &str| ReviewFailure::SignedOut { host: host.into() };
        assert_eq!(run(out("github.com"), None).unwrap(), "gh auth login");
        assert_eq!(
            run(out("git.acme.com"), None).unwrap(),
            "gh auth login --hostname git.acme.com"
        );
        let org = |url| ReviewFailure::OrgSignIn { url };
        assert_eq!(
            run(org(None), Some("git.acme.com")).unwrap(),
            "gh auth refresh --hostname git.acme.com"
        );
        let page = Some("https://github.com/orgs/acme/sso".to_owned());
        assert_eq!(run(org(page), Some("github.com")), None);
        assert_eq!(run(ReviewFailure::Offline {}, Some("github.com")), None);
    }
}
