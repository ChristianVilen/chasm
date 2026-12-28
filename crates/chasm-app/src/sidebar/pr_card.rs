//! A pull request badge's [card](super::hover_card): what decides whether
//! the pull request can merge: its checks, with the failing and running
//! ones by name, its review, and its conflicts. A check in the card opens
//! its details, and the line of its review comments opens them in the
//! changes panel. They are read while the card shows.

use std::any::Any;
use std::time::Duration;

use chasm_client::View;
use chasm_protocol::{
    Action, Checks, PrCheck, PrState, PullRequest, PullReview, Review, Topic, WorktreeRef,
};
use gpui::{
    AnyElement, App, Div, Entity, FontWeight, Rgba, SharedString, Subscription, Window, div,
    prelude::*,
};

use super::hover_card::{self, Card, close};
use crate::hosts::{HostRegistry, Hosted};
use crate::icons::{Icon, icon};
use crate::review_failure;
use crate::style::{self, Typed as _};
use crate::sync::{Lease, SyncHub};
use chasm_ui::fade::Hover as Reveal;

/// How old review comments are read again as the card opens.
const OLD: Duration = Duration::from_secs(60);
/// Checks listed by name; the rest are counted.
const LISTED: usize = 4;

/// The hold on the review of the pull request a card shows.
struct Comments {
    of: Hosted<WorktreeRef>,
    hub: Entity<SyncHub>,
    lease: Lease,
    _told: Subscription,
}

impl Comments {
    /// Has the review of `of`'s pull request read, and `window` drawn again
    /// as it is told.
    fn read(of: &Hosted<WorktreeRef>, window: &Window, cx: &mut App) -> Option<Box<Self>> {
        let hosts = HostRegistry::try_global(cx)?;
        let hub = hosts.read(cx).get(&of.host)?.hub().clone();
        let worktree = of.value.clone();
        let topic = Topic::PullReview { worktree };
        let lease = hub.update(cx, |hub, cx| hub.acquire(topic, cx));
        let window = window.window_handle();
        let told = cx.observe(lease.cell(), move |_, cx| {
            let _ = window.update(cx, |_, window, _| window.refresh());
        });
        Some(Box::new(Self {
            of: of.clone(),
            hub,
            lease,
            _told: told,
        }))
    }

    fn told<'a>(&self, cx: &'a App) -> Option<&'a PullReview> {
        match self.hub.read(cx).view(&self.lease) {
            Some((View::PullReview(review), _)) => Some(review),
            _ => None,
        }
    }

    /// Has them read again if a hold from before kept what was told so
    /// long that it may have changed: only a new one tells chasmd that
    /// they are opened.
    fn renew(&self, now_ms: i64, cx: &mut App) {
        let old = |r: &PullReview| {
            let at = r.at.as_ref().filter(|_| r.failure.is_none() && !r.reading);
            at.is_some_and(|at| now_ms - at.read_ms > OLD.as_millis() as i64)
        };
        if self.told(cx).is_some_and(old) {
            let worktree = self.of.value.clone();
            (self.hub).update(cx, |hub, _| hub.act(Action::ReadReview { worktree }));
        }
    }
}

/// The card of `pr`, of `of`'s branch.
#[derive(Clone)]
pub struct PrCard {
    pub pr: PullRequest,
    pub of: Hosted<WorktreeRef>,
}

impl Card for PrCard {
    const NAME: &'static str = "pr-card";

    /// Reads the review comments; it holds none when there can be none open.
    fn opened(&self, window: &mut Window, cx: &mut App) -> Option<Box<dyn Any>> {
        Some(read(&self.pr, &self.of, window, cx)?)
    }

    fn draw(&self, window: &mut Window, cx: &mut App) -> Div {
        follow(&self.pr, &self.of, window, cx);
        let comments = comments_part(&self.pr, &self.of, cx);
        card(&self.pr, comments, super::now_ms(), cx)
    }
}

/// The colour of a pull request in `state`.
fn state_color(state: PrState) -> Rgba {
    match state {
        PrState::Open => style::run(),
        PrState::Draft => style::draft(),
        PrState::Merged => style::merged(),
        PrState::Closed => style::faint(),
    }
}

pub(super) fn check_look(state: Checks) -> (Icon, Rgba) {
    match state {
        Checks::Passing => (Icon::ChecksPassing, style::run()),
        Checks::Failing => (Icon::ChecksFailing, style::fail()),
        Checks::Pending => (Icon::ChecksPending, style::wait()),
    }
}

/// A line of the card's facts: a glyph in its colour, what it is, and
/// after it, quieter, the detail.
fn fact(glyph: Icon, color: Rgba, what: String, detail: Option<String>, cx: &App) -> Div {
    div()
        .flex()
        .items_start()
        .gap(style::space::S7)
        .min_w_0()
        .ty(style::ty::CAPTION)
        .child(
            div()
                .flex_none()
                .w(style::icon::I12)
                .child(crate::icons::beside_text(
                    icon(glyph, style::icon::I12).text_color(color),
                    style::ty::CAPTION,
                    cx,
                )),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(style::text())
                .child(SharedString::from(what))
                .children(detail.map(|d| {
                    div()
                        .text_color(style::faint())
                        .child(SharedString::from(d))
                })),
        )
}

/// Names as a list: "a", "a and b", "a, b and 2 others".
fn names<'a>(all: impl Iterator<Item = &'a str>) -> String {
    let all: Vec<&str> = all.collect();
    match all.as_slice() {
        [] => String::new(),
        [a] => (*a).to_owned(),
        [a, b] => format!("{a} and {b}"),
        [a, b, c] => format!("{a}, {b} and {c}"),
        [a, b, rest @ ..] => format!("{a}, {b} and {} others", rest.len()),
    }
}

/// A check's row on the checks' rail: a dot in its state's colour and its
/// name, and under the pointer a chevron when the row opens its details.
fn check_row(at: usize, check: &PrCheck) -> AnyElement {
    let (_, color) = check_look(check.state);
    let group = SharedString::from(format!("pr-card-check-{at}"));
    let link = check.url.is_some();
    let row = div()
        .id(("pr-card-check", at))
        .debug_selector(move || format!("ci-check-{at}"))
        .group(group.clone())
        .flex()
        .items_center()
        .gap(style::space::S5)
        .min_w_0()
        .h(style::height::H20)
        .pl(style::space::S4)
        .pr(style::space::S5)
        .rounded(style::radius::R4)
        .ty(style::ty::CAPTION)
        .text_color(style::muted())
        .child(icon(Icon::Dot, style::icon::I12).text_color(color))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(SharedString::from(check.name.clone())),
        )
        .when(link, |d| {
            d.child(Reveal::probe(group.clone()))
                .child(Reveal::revealed(
                    icon(Icon::ChevronRight, style::icon::I11).text_color(style::muted()),
                    &group,
                ))
        });
    match check.url.clone() {
        Some(url) => row
            .cursor_pointer()
            .hover(|s| s.bg(style::hover()).text_color(style::text()))
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                crate::dev_control::open_url(&url, cx);
                close(window);
            })
            .into_any_element(),
        None => row.into_any_element(),
    }
}

/// The checks' line and the failing and running ones by name.
fn checks_part(pr: &PullRequest, cx: &App) -> Option<Div> {
    let rollup = pr.checks?;
    let (glyph, color) = check_look(rollup);
    let what = match rollup {
        Checks::Passing => "Checks passed",
        Checks::Failing => "Checks failing",
        Checks::Pending => "Checks running",
    };
    let detail = pr.check_counts.map(|c| {
        let mut parts = Vec::new();
        if c.failing > 0 {
            parts.push(format!("{} failing", c.failing));
        }
        if c.pending > 0 {
            parts.push(format!("{} running", c.pending));
        }
        if c.passing > 0 {
            parts.push(format!("{} passed", c.passing));
        }
        parts.join(" · ")
    });
    let line = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(style::space::S8)
        .child(fact(glyph, color, what.to_owned(), None, cx).flex_none())
        .children(detail.filter(|d| !d.is_empty()).map(|d| {
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .ty(style::ty::CAPTION)
                .text_color(style::faint())
                .child(SharedString::from(d))
        }));
    let listed = pr.check_runs.len().min(LISTED);
    let shown = |state| {
        let listed = pr.check_runs.iter().take(LISTED);
        listed.filter(|c| c.state == state).count() as u32
    };
    let more = pr.check_counts.map(|c| {
        let failing = c.failing.saturating_sub(shown(Checks::Failing));
        let running = c.pending.saturating_sub(shown(Checks::Pending));
        // "failing" only when the listed ones are too, so it reads as more.
        let more_failing = match (failing, shown(Checks::Failing)) {
            (0, _) => None,
            (n, 0) => Some(format!("{n} failing")),
            (n, _) => Some(format!("{n} more failing")),
        };
        let more_running = match (running, shown(Checks::Pending)) {
            (0, _) => None,
            (n, 0) => Some(format!("{n} running")),
            (n, _) => Some(format!("{n} more running")),
        };
        [more_failing, more_running]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ")
    });
    let more = more.filter(|m| !m.is_empty());
    // A rail down from the checks' glyph, as the sidebar hangs a body
    // under its heading.
    let list = (listed > 0).then(|| {
        div()
            .flex()
            .flex_col()
            .ml(style::r(5.5))
            .pl(style::space::S7)
            .border_l_1()
            .border_color(style::border())
            .children(
                (pr.check_runs.iter().take(LISTED).enumerate()).map(|(at, c)| check_row(at, c)),
            )
            .when_some(more, |d, more| {
                d.child(
                    div()
                        .h(style::height::H18)
                        .flex()
                        .items_center()
                        // Under the names, past the dots.
                        .pl(style::r(21.))
                        .ty(style::ty::CAPTION)
                        .text_color(style::faint())
                        .child(SharedString::from(more)),
                )
            })
    });
    Some(
        div()
            .flex()
            .flex_col()
            .gap(style::space::S2)
            .child(line)
            .children(list),
    )
}

/// The review's line: what it is, and who.
fn review_part(pr: &PullRequest, cx: &App) -> Option<Div> {
    let by = |r: Review| {
        names(
            pr.reviewers
                .iter()
                .filter(|p| p.review == r)
                .map(|p| p.name.as_str()),
        )
    };
    let approved = by(Review::Approved);
    let changes = by(Review::ChangesRequested);
    let waiting = by(Review::Required);
    let (glyph, color, what, detail) = match pr.review {
        Some(Review::ChangesRequested) => (
            Icon::StatusFailed,
            style::fail(),
            "Changes requested",
            Some(changes)
                .filter(|n| !n.is_empty())
                .map(|n| format!("by {n}")),
        ),
        Some(Review::Required) => (
            Icon::StatusAsk,
            style::wait(),
            "Review required",
            match (waiting.is_empty(), approved.is_empty()) {
                (false, _) => Some(format!("waiting on {waiting}")),
                (true, false) => Some(format!("approved by {approved}")),
                (true, true) => None,
            },
        ),
        Some(Review::Approved) => (
            Icon::Check,
            style::run(),
            "Approved",
            Some(approved)
                .filter(|n| !n.is_empty())
                .map(|n| format!("by {n}")),
        ),
        // Some of the reviewers' own, where GitHub decides nothing.
        None if !changes.is_empty() => (
            Icon::StatusFailed,
            style::fail(),
            "Changes requested",
            Some(format!("by {changes}")),
        ),
        None if !approved.is_empty() => (
            Icon::Check,
            style::run(),
            "Approved",
            Some(format!("by {approved}")),
        ),
        None => return None,
    };
    Some(inline_fact(glyph, color, what, detail, cx))
}

/// [`fact`] with its detail after it on the same line, cut to fit.
fn inline_fact(glyph: Icon, color: Rgba, what: &str, detail: Option<String>, cx: &App) -> Div {
    div()
        .flex()
        .items_center()
        .gap(style::space::S7)
        .min_w_0()
        .ty(style::ty::CAPTION)
        .child(crate::icons::beside_text(
            icon(glyph, style::icon::I12).text_color(color),
            style::ty::CAPTION,
            cx,
        ))
        .child(
            div()
                .flex_none()
                .text_color(style::text())
                .child(SharedString::from(what.to_owned())),
        )
        .children(detail.map(|d| {
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(style::faint())
                .child(SharedString::from(d))
        }))
}

/// What the card says of the review comments.
#[derive(Debug, PartialEq)]
enum Said {
    /// None are open, or nothing is known of them yet.
    Nothing,
    Reading,
    Open(usize),
    /// They couldn't be read, for this reason; `known` were open before.
    Failed {
        known: Option<usize>,
        why: String,
    },
}

/// What to say of `review`, as chasmd told it of the pull request `number`.
/// `cut_off` says why chasmd tells no more, if it doesn't.
fn said(
    review: Option<&PullReview>,
    number: u64,
    cut_off: Option<String>,
    why: impl FnOnce(&chasm_protocol::ReviewFailure) -> String,
) -> Said {
    // The branch may have another pull request by now.
    let review = review.filter(|r| r.pull.as_ref().is_none_or(|p| p.number == number));
    let open = (review.filter(|r| r.at.is_some())).map(|r| r.threads.len());
    let failed = cut_off.or_else(|| review.and_then(|r| r.failure.as_ref()).map(why));
    if let Some(why) = failed {
        let known = open.filter(|n| *n > 0);
        return Said::Failed { known, why };
    }
    match open {
        Some(0) => Said::Nothing,
        Some(open) => Said::Open(open),
        None if review.is_none_or(|r| r.reading) => Said::Reading,
        None => Said::Nothing,
    }
}

/// Has the comments on `pr` read, if it can have any open.
fn read(
    pr: &PullRequest,
    of: &Hosted<WorktreeRef>,
    window: &Window,
    cx: &mut App,
) -> Option<Box<Comments>> {
    let comments = is_live(pr).then(|| Comments::read(of, window, cx))??;
    comments.renew(super::now_ms(), cx);
    Some(comments)
}

/// A badge may come to be of another worktree under a resting pointer, or its
/// pull request be merged or opened again: the card that shows is then of
/// `of`'s comments, or of none.
fn follow(pr: &PullRequest, of: &Hosted<WorktreeRef>, window: &Window, cx: &mut App) {
    let stays = hover_card::held(|comments: Option<&Comments>| match comments {
        Some(c) => is_live(pr) && c.of == *of,
        None => !is_live(pr),
    });
    if stays == Some(false) {
        let read = read(pr, of, window, cx);
        hover_card::hold(read.map(|c| c as Box<dyn Any>));
    }
}

/// Whether `pr` can still have comments to answer to.
fn is_live(pr: &PullRequest) -> bool {
    matches!(pr.state, PrState::Open | PrState::Draft)
}

/// The line of the review comments open on GitHub, which opens them in the
/// changes panel, or why they couldn't be read.
fn comments_part(pr: &PullRequest, of: &Hosted<WorktreeRef>, cx: &App) -> Option<AnyElement> {
    let (told, cut_off) = hover_card::held(|comments: Option<&Comments>| {
        comments.map(|c| (c.told(cx), review_failure::cut_off(c.hub.read(cx), cx)))
    })??;
    let said = said(told, pr.number, cut_off, |failure| {
        let machine = review_failure::machine(&of.host, cx);
        review_failure::in_short(failure, machine.as_deref())
    });
    comments_line(said, of.clone(), cx)
}

/// How many review comments: "7 review comments".
fn counted(open: usize) -> String {
    crate::fmt::plural(open, "review comment", "review comments")
}

fn comments_line(said: Said, of: Hosted<WorktreeRef>, cx: &App) -> Option<AnyElement> {
    let line = match said {
        Said::Nothing => return None,
        Said::Reading => {
            let what = "Reading review comments…";
            let line = inline_fact(Icon::Comment, style::faint(), what, None, cx);
            let line = line.debug_selector(|| "pr-card-comments-reading".into());
            return Some(
                chasm_ui::fade::once_slow("pr-card-reading", div(), line).into_any_element(),
            );
        }
        Said::Open(open) => fact(Icon::Comment, style::muted(), counted(open), None, cx),
        Said::Failed { known, why } => {
            let what = match known {
                Some(open) => format!("{}, maybe old", counted(open)),
                None => "Can’t read the review comments".to_owned(),
            };
            fact(Icon::Warn, style::wait(), what, Some(why), cx)
        }
    };
    let row = div()
        .id("pr-card-comments")
        .debug_selector(|| "pr-card-comments".into())
        .flex()
        .items_start()
        .gap(style::space::S7)
        // Its ground reaches past the other lines, which its text is in
        // line with.
        .mx(-style::space::S5)
        .my(-style::space::S2)
        .px(style::space::S5)
        .py(style::space::S2)
        .rounded(style::radius::R4)
        .cursor_pointer()
        .hover(|s| s.bg(style::hover()))
        .child(line.flex_1())
        .child(div().flex_none().child(crate::icons::beside_text(
            icon(Icon::ChevronRight, style::icon::I11).text_color(style::muted()),
            style::ty::CAPTION,
            cx,
        )))
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            close(window);
            let Some(root) = window.root::<crate::shell::Root>().flatten() else {
                return;
            };
            let event = super::SidebarEvent::OpenReview(of.value.clone());
            root.update(cx, |root, cx| {
                root.handle_hosted_sidebar_event(of.host.clone(), event, window, cx)
            });
        });
    Some(row.into_any_element())
}

/// Whether it merges cleanly, while it can still merge.
fn merge_part(pr: &PullRequest, cx: &App) -> Option<Div> {
    let base = pr.base.as_ref().map(|b| b.branch.as_str());
    Some(match pr.mergeable? {
        true => inline_fact(Icon::Check, style::run(), "No conflicts", None, cx),
        false => inline_fact(
            Icon::Warn,
            style::fail(),
            "Conflicts",
            base.map(|b| format!("with {b}")),
            cx,
        ),
    })
}

fn watch_label(state: &str, row: Option<&chasm_protocol::Row>) -> String {
    match row {
        Some(chasm_protocol::Row::Session(s)) => {
            format!("{state} · {}", super::model::agent_title(s))
        }
        _ => state.to_owned(),
    }
}

/// The card's content for `pr`, with the line of its review comments, at
/// `now_ms`.
fn card(pr: &PullRequest, comments: Option<AnyElement>, now_ms: i64, cx: &App) -> Div {
    let state_color = state_color(pr.state);
    let state = match pr.state {
        PrState::Open => "Open",
        PrState::Draft => "Draft",
        PrState::Merged => "Merged",
        PrState::Closed => "Closed",
    };
    let pill = div()
        .flex_none()
        .flex()
        .items_center()
        .gap(style::space::S4)
        .h(style::height::H18)
        .px(style::space::S6)
        .rounded(style::radius::R4)
        .bg(style::alpha(state_color, 0.13))
        .text_color(state_color)
        .ty(style::ty::MICRO)
        .font_weight(FontWeight::MEDIUM)
        .child(icon(Icon::Pr, style::icon::I10).text_color(state_color))
        .child(state);
    let updated = pr
        .updated_ms
        .map(|at| match super::ago(at, now_ms).as_str() {
            "now" => "updated just now".to_owned(),
            ago => format!("updated {ago} ago"),
        });
    let head = div()
        .flex()
        .items_center()
        .gap(style::space::S7)
        .child(pill)
        .child(
            div()
                .flex_none()
                .text_color(style::muted())
                .child(SharedString::from(format!("#{}", pr.number)))
                .beside(style::ty::CAPTION.mono(), style::ty::CAPTION),
        )
        .child(div().flex_1())
        .children(updated.map(|u| {
            div()
                .flex_none()
                .ty(style::ty::CAPTION)
                .text_color(style::faint())
                .child(SharedString::from(u))
        }));
    let title = pr.title.clone().map(|t| {
        div()
            .ty(style::ty::LABEL)
            .font_weight(FontWeight::MEDIUM)
            .text_color(style::strong())
            .line_clamp(2)
            .text_ellipsis()
            .child(SharedString::from(t))
    });
    let branches = match (pr.base.as_ref(), pr.head_branch.as_ref()) {
        (None, None) => None,
        (base, head) => Some(
            div()
                .flex()
                .items_center()
                .gap(style::space::S5)
                .min_w_0()
                .ty(style::ty::CAPTION.mono())
                .text_color(style::faint())
                .children(base.map(|b| {
                    div()
                        .flex_none()
                        .text_color(style::muted())
                        .child(SharedString::from(b.branch.clone()))
                }))
                .when(base.is_some() && head.is_some(), |d| {
                    d.child(div().flex_none().child("←"))
                })
                .children(head.map(|h| {
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(style::muted())
                        .child(SharedString::from(h.clone()))
                })),
        ),
    };
    let open = matches!(pr.state, PrState::Open | PrState::Draft);
    let facts: Vec<AnyElement> = if open {
        [
            checks_part(pr, cx).map(Div::into_any_element),
            review_part(pr, cx).map(Div::into_any_element),
            comments,
            merge_part(pr, cx).map(Div::into_any_element),
        ]
        .into_iter()
        .flatten()
        .collect()
    } else {
        Vec::new()
    };
    let ended = match pr.state {
        PrState::Merged => Some("Merged"),
        PrState::Closed => Some("Closed without merging"),
        _ => None,
    }
    .map(|what| {
        let into = pr.base.as_ref().filter(|_| pr.state == PrState::Merged);
        inline_fact(
            if pr.state == PrState::Merged {
                Icon::Pr
            } else {
                Icon::X
            },
            state_color,
            what,
            into.map(|b| format!("into {}", b.branch)),
            cx,
        )
    });
    div()
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .flex_col()
                .gap(style::space::S6)
                .px(style::space::S12)
                .pt(style::space::S10)
                .pb(style::r(11.))
                .child(head)
                .children(title)
                .children(branches)
                .children(pr.watch.clone().map(|w| {
                    let state = if w.interrupted {
                        "CI interrupted"
                    } else {
                        "Watching CI"
                    };
                    let hub = crate::sync::SyncHub::try_global(cx);
                    let row = hub.as_ref().and_then(|hub| {
                        hub.read(cx)
                            .index()?
                            .get(&chasm_protocol::Key::Session { id: w.session })
                    });
                    div()
                        .flex()
                        .gap(style::space::S6)
                        .ty(style::ty::CAPTION)
                        .text_color(style::muted())
                        .debug_selector(move || state.to_owned())
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .child(watch_label(state, row)),
                        )
                        .child(
                            div()
                                .id("stop-ci")
                                .debug_selector(|| "stop-ci".into())
                                .flex_none()
                                .text_color(style::text())
                                .cursor_pointer()
                                .child("Stop")
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    crate::sync::SyncHub::global(cx).update(cx, |hub, _| {
                                        hub.fetch(chasm_protocol::FetchReq::Ci {
                                            session: w.session,
                                            command: chasm_protocol::CiCommand::Stop {
                                                generation: Some(w.generation.clone()),
                                            },
                                        })
                                    });
                                }),
                        )
                })),
        )
        .when(!facts.is_empty() || ended.is_some(), |d| {
            d.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(style::space::S8)
                    .px(style::space::S12)
                    .pt(style::space::S10)
                    .pb(style::space::S12)
                    .border_t_1()
                    .border_color(style::border())
                    .children(facts)
                    .children(ended),
            )
        })
}

#[cfg(test)]
mod tests {
    use gpui::{point, px};

    use super::*;

    #[gpui::test]
    fn ci_watch_card(cx: &mut gpui::TestAppContext) {
        struct Demo(PullRequest);
        impl Render for Demo {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                card(&self.0, None, 0, cx)
            }
        }
        let hub = cx.update(crate::sync::SyncHub::init_offline);
        let session = "01MA2318KE9T8NNKF3A7QMDMKD".parse().unwrap();
        let url = "https://github.com/acme/widget/actions/runs/7";
        let (demo, cx) = cx.add_window_view(|_, _| {
            Demo(PullRequest {
                number: 7,
                checks: Some(Checks::Failing),
                check_runs: vec![PrCheck {
                    name: "linux".into(),
                    url: Some(url.into()),
                    state: Checks::Failing,
                }],
                watch: Some(chasm_protocol::CiWatcher {
                    session,
                    generation: "g".into(),
                    interrupted: false,
                }),
                ..Default::default()
            })
        });
        assert!(cx.debug_bounds("Watching CI").is_some());
        let check = cx.debug_bounds("ci-check-0").unwrap();
        cx.simulate_click(check.center(), gpui::Modifiers::none());
        assert_eq!(cx.opened_url().as_deref(), Some(url));
        demo.update(cx, |v, cx| {
            v.0.watch.as_mut().unwrap().interrupted = true;
            cx.notify()
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("CI interrupted").is_some());
        let stop = cx.debug_bounds("stop-ci").unwrap();
        cx.simulate_click(stop.center(), gpui::Modifiers::none());
        assert_eq!(
            hub.read_with(cx, |hub, _| hub.asked()[0].1.clone()),
            chasm_protocol::FetchReq::Ci {
                session,
                command: chasm_protocol::CiCommand::Stop {
                    generation: Some("g".into())
                }
            }
        );
    }

    /// It lets go of the review, and isn't back with the badge.
    #[gpui::test]
    fn a_card_ends_with_its_badge(cx: &mut gpui::TestAppContext) {
        struct Badge(bool);
        impl Render for Badge {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let of = Hosted {
                    host: crate::hosts::HostId::Local,
                    value: WorktreeRef {
                        project: chasm_protocol::ProjectId("p".into()),
                        path: "/w".into(),
                    },
                };
                let badge = div().id("badge").size(px(20.));
                let pr = PullRequest::default();
                div().size_full().children(
                    self.0
                        .then(|| hover_card::hook(badge, "badge".into(), PrCard { pr, of })),
                )
            }
        }
        cx.update(crate::sync::SyncHub::init_offline);
        let (view, cx) = cx.add_window_view(|_, _| Badge(true));
        let shows =
            |cx: &mut gpui::VisualTestContext| cx.update(|window, _| hover_card::shows(window));
        cx.simulate_mouse_move(point(px(10.), px(10.)), None, gpui::Modifiers::none());
        view.update(cx, |_, cx| cx.notify());
        cx.executor().advance_clock(hover_card::DWELL);
        cx.run_until_parked();
        assert!(shows(cx));
        for drawn in [false, true] {
            view.update(cx, |view, cx| {
                view.0 = drawn;
                cx.notify();
            });
            cx.run_until_parked();
            // State no longer drawn is let go of as the next update ends.
            cx.update(|_, _| {});
            assert!(!shows(cx), "{drawn}");
        }
    }

    #[test]
    fn the_comments_line_says_the_open_ones_or_why_they_are_not_known() {
        use chasm_protocol::{PullRef, ReviewFailure};
        let why = |_: &ReviewFailure| "why".to_owned();
        let of = |failure| PullReview {
            pull: Some(PullRef {
                host: "github.com".into(),
                owner: "acme".into(),
                name: "billing".into(),
                number: 7,
            }),
            failure,
            ..Default::default()
        };
        let read = |open, failure| PullReview {
            at: Some(chasm_protocol::ReviewedAt {
                head: "h".into(),
                base: "b".into(),
                read_ms: 0,
            }),
            threads: (0..open)
                .map(|n| chasm_protocol::ReviewThread {
                    id: n.to_string(),
                    path: "a.rs".into(),
                    on: chasm_protocol::ThreadOn::File {},
                    comments: Vec::new(),
                    state: chasm_protocol::ThreadState::Open {},
                    checked: true,
                    new: 0,
                    since_sent: 0,
                })
                .collect(),
            ..of(failure)
        };
        let failed = |known| Said::Failed {
            known,
            why: "why".into(),
        };
        assert_eq!(said(None, 7, None, why), Said::Reading);
        assert_eq!(said(Some(&read(5, None)), 7, None, why), Said::Open(5));
        assert_eq!(said(Some(&read(0, None)), 7, None, why), Said::Nothing);
        let mut reading = of(None);
        reading.reading = true;
        assert_eq!(said(Some(&reading), 7, None, why), Said::Reading);
        let offline = || Some(ReviewFailure::Offline {});
        let old = |open| said(Some(&read(open, offline())), 7, None, why);
        assert_eq!(old(5), failed(Some(5)));
        // None open when last read says nothing of now.
        assert_eq!(old(0), failed(None));
        let unknown = PullReview {
            failure: offline(),
            ..Default::default()
        };
        assert_eq!(said(Some(&unknown), 7, None, why), failed(None));
        let away = || Some("why".to_owned());
        let cut_off = said(Some(&read(5, None)), 7, away(), why);
        assert_eq!(cut_off, failed(Some(5)));
        assert_eq!(said(None, 7, away(), why), failed(None));
        // Another pull request's number isn't this one's.
        assert_eq!(said(Some(&read(5, None)), 8, None, why), Said::Reading);
    }
}
