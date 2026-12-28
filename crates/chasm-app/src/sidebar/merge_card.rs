//! The count of the merges into a branch, on its line, and the
//! [card](super::hover_card) that lists them, newest first. A row says what
//! its merge did and opens its commits in the changes panel. While the
//! pointer is on the count or its card the count stays with all it had,
//! though chasmd tells of those merges no more.

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use chasm_protocol::HistoryCommit;

use super::hover_card::Rest;
use super::merge::{LandedCount, LandedMerge, commits};
use super::*;
use crate::chat::commit_links::CommitProbe;
use crate::hosts::HostId;

/// How long a count that only the pointer kept stays after it left.
const LINGER_MS: i64 = 3000;
/// The rows in view at once; half of the next shows that there are more.
const ROWS: usize = 8;
/// A row's height, in design pixels.
const ROW: f32 = 40.;

/// The count the pointer came onto last.
struct Kept {
    host: HostId,
    worktree: WorktreeRef,
    count: LandedCount,
}

thread_local! {
    static KEPT: RefCell<Option<Kept>> = const { RefCell::new(None) };
}

/// The element ID of the count on the line of `worktree`.
fn id(host: &HostId, worktree: &WorktreeRef) -> SharedString {
    format!("landed-{host}-{}", worktree.path).into()
}

/// Adds to `counts`, those of the merges chasmd tells of on `host`, what the
/// pointer keeps.
pub(super) fn keep(host: &HostId, counts: &mut HashMap<WorktreeRef, LandedCount>) {
    KEPT.with_borrow(|kept| {
        let Some(kept) = kept.as_ref().filter(|k| k.host == *host) else {
            return;
        };
        let told = counts.remove(&kept.worktree);
        if let Some(count) = kept.with(told, hover_card::rest(&id(host, &kept.worktree))) {
            counts.insert(kept.worktree.clone(), count);
        }
    });
}

impl Kept {
    /// The count to show, `told` being that of the merges chasmd tells of.
    fn with(&self, told: Option<LandedCount>, rest: Rest) -> Option<LandedCount> {
        match (rest, told) {
            (Rest::On, told) => {
                let mut count = self.count.clone();
                let new = told.into_iter().flat_map(|t| t.merges);
                for merge in new {
                    match count.merges.iter_mut().find(|m| m.id == merge.id) {
                        Some(was) => *was = merge,
                        None => count.merges.push(merge),
                    }
                }
                count.until_ms = None;
                count.kept = true;
                Some(count)
            }
            (_, Some(told)) => Some(told),
            (Rest::Ended(at), None) => Some(LandedCount {
                until_ms: Some(at + LINGER_MS),
                kept: false,
                ..self.count.clone()
            }),
            (Rest::Off, None) => None,
        }
    }
}

/// How many merges landed on the branch of `worktree`, after its name,
/// clear of the buttons the pointer reveals at the end of its line.
pub(super) fn landed_tag(count: &LandedCount, worktree: &WorktreeRef, cx: &Ctx) -> Option<Div> {
    let opacity = count.opacity(cx.now_ms, cx.props.still);
    if opacity <= 0. {
        return None;
    }
    let host = &cx.props.host;
    let id = id(host, worktree);
    let selector = format!("landed-{}", worktree.path);
    let tag = div()
        .id(id.clone())
        .debug_selector(move || selector)
        .relative()
        .flex()
        .items_center()
        .gap(style::r(4.))
        .opacity(opacity)
        .whitespace_nowrap()
        .text_color(style::muted())
        .child(icon(Icon::StatusDone, style::icon::I12).text_color(style::merged()))
        .child(
            div()
                .child(SharedString::from(format!("{} merged", count.merges.len())))
                .beside(style::ty::CAPTION, style::ty::CAPTION.mono()),
        )
        .children(crate::dev_control::maybe_target(|| {
            format!(
                "landed-{}-{}",
                count.merges.len(),
                crate::paths::basename(&worktree.path)
            )
        }));
    let card = MergesCard {
        count: count.clone(),
        of: Hosted {
            host: host.clone(),
            value: worktree.clone(),
        },
        on_event: cx.on_event.clone(),
    };
    Some(div().flex_none().child(hover_card::hook(tag, id, card)))
}

/// The card of the merges into the branch of `of`.
#[derive(Clone)]
struct MergesCard {
    count: LandedCount,
    of: Hosted<WorktreeRef>,
    on_event: OnEvent,
}

impl MergesCard {
    fn keep(&self) {
        let kept = Kept {
            host: self.of.host.clone(),
            worktree: self.of.value.clone(),
            count: self.count.clone(),
        };
        KEPT.set(Some(kept));
    }

    /// The commit of each merge, newest first, as far as they are known;
    /// asks for the others.
    fn listed(&self, cx: &mut App) -> Vec<(&LandedMerge, Option<Rc<HistoryCommit>>)> {
        let found = CommitProbe::global(cx).read(cx).commits();
        let place = (self.of.host.clone(), self.of.value.clone());
        (self.count.merges.iter().rev())
            .map(|m| {
                let commit = m.head.as_ref().and_then(|head| found.find(&place, head));
                (m, commit)
            })
            .collect()
    }
}

impl hover_card::Card for MergesCard {
    const NAME: &'static str = "merges-card";

    fn rested(&self, cx: &mut App) {
        self.keep();
        // Read by the time the card shows.
        self.listed(cx);
    }

    fn opened(&self, window: &mut Window, cx: &mut App) -> Option<Box<dyn Any>> {
        let window = window.window_handle();
        let probe = CommitProbe::global(cx);
        let told = cx.observe(&probe, move |_, cx| {
            let _ = window.update(cx, |_, window, _| window.refresh());
        });
        Some(Box::new(told))
    }

    fn draw(&self, _: &mut Window, cx: &mut App) -> Div {
        self.keep();
        let merges = self.listed(cx);
        let more = merges.len() > ROWS;
        let rows: Vec<_> = (merges.into_iter().enumerate())
            .map(|(at, (merge, commit))| self.row(at, merge, commit))
            .collect();
        let list = div()
            .id("merges-card-list")
            .flex()
            .flex_col()
            .px(style::space::S6)
            .py(style::space::S6)
            .when(more, |d| d.max_h(style::r(6. + ROW * (ROWS as f32 + 0.5))))
            .overflow_y_scroll()
            .children(rows);
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(style::space::S7)
                    .px(style::space::S12)
                    .py(style::space::S8)
                    .border_b_1()
                    .border_color(style::border())
                    .ty(style::ty::LABEL)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(style::strong())
                    .child(
                        icon(Icon::StatusDone, style::icon::I13)
                            .flex_none()
                            .text_color(style::merged()),
                    )
                    .child(div().min_w_0().truncate().child(SharedString::from(format!(
                        "{} merged into {}",
                        self.count.merges.len(),
                        self.count.into
                    )))),
            )
            .child(chasm_ui::scroll_edges::shaded(list))
    }
}

/// What a merge's row says it did, and its branch where that isn't it: the
/// subject of its commit, the title of its agent where that sums up several,
/// or else the branch.
fn said<'a>(
    merge: &'a LandedMerge,
    commit: Option<&'a HistoryCommit>,
) -> (&'a str, Option<&'a str>) {
    let subject = commit.map(|c| c.subject.as_str()).filter(|s| !s.is_empty());
    let title = merge.title.as_deref();
    let what = match merge.commits {
        Some(2..) => title.or(subject),
        _ => subject.or(title),
    };
    match what {
        Some(what) => (what, Some(&merge.branch)),
        None => (&merge.branch, None),
    }
}

impl MergesCard {
    /// The row of `merge`, which opens its commits if `commit`, the last of
    /// them, is found.
    fn row(&self, at: usize, merge: &LandedMerge, commit: Option<Rc<HistoryCommit>>) -> AnyElement {
        let (what, branch) = said(merge, commit.as_deref());
        let group = SharedString::from(format!("merges-card-row-{at}"));
        let cut = |text: &str| {
            div()
                .min_w_0()
                .truncate()
                .child(SharedString::from(text.to_owned()))
        };
        let row =
            div()
                .id(("merges-card-row", at))
                .debug_selector(move || format!("merges-card-row-{at}"))
                .relative()
                .group(group.clone())
                .flex_none()
                .flex()
                .items_center()
                .gap(style::space::S6)
                .h(style::r(ROW))
                .px(style::space::S6)
                .rounded(style::radius::R4)
                .children(crate::dev_control::maybe_target(|| {
                    format!("merges-card-{}", merge.branch)
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(cut(what).ty(style::ty::LABEL).text_color(style::text()))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(style::space::S8)
                                .ty(style::ty::CAPTION)
                                .text_color(style::faint())
                                .children(branch.map(|b| {
                                    cut(b).beside(style::ty::CAPTION.mono(), style::ty::CAPTION)
                                }))
                                .children(merge.commits.map(|n| {
                                    div().flex_none().child(SharedString::from(commits(n)))
                                })),
                        ),
                );
        let Some(commit) = commit else {
            return row.into_any_element();
        };
        let (on_event, worktree) = (self.on_event.clone(), self.of.value.clone());
        let count = merge.commits.unwrap_or(1);
        row.cursor_pointer()
            .hover(|s| s.bg(style::hover()))
            .child(Hover::probe(group.clone()))
            .child(Hover::revealed(
                icon(Icon::ChevronRight, style::icon::I11)
                    .flex_none()
                    .text_color(style::muted()),
                &group,
            ))
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                hover_card::close(window);
                let commit = Box::new((*commit).clone());
                let event = SidebarEvent::OpenMerge(worktree.clone(), commit, count);
                on_event(event, window, cx);
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn merge(branch: &str, commits: Option<u64>, title: Option<&str>) -> LandedMerge {
        LandedMerge {
            id: chasm_client::new_action_id(),
            branch: branch.into(),
            head: Some("a".into()),
            commits,
            title: title.map(str::to_owned),
        }
    }

    fn commit(subject: &str) -> HistoryCommit {
        HistoryCommit {
            oid: "a".into(),
            parents: vec![],
            subject: subject.into(),
            body: String::new(),
            body_cut: false,
            author: "A".into(),
            authored_ms: 0,
            committed_ms: 0,
            turn: None,
            pushed: false,
            cut_off: false,
        }
    }

    #[test]
    fn a_row_says_what_its_merge_did() {
        let of = |commits, title, subject: Option<&str>| {
            let commit = subject.map(commit);
            let merge = merge("b", commits, title);
            let (what, branch) = said(&merge, commit.as_ref());
            (what.to_owned(), branch.is_some())
        };
        let is = |what: &str, branch| (what.to_owned(), branch);
        assert_eq!(of(Some(1), Some("t"), Some("s")), is("s", true));
        assert_eq!(of(Some(3), Some("t"), Some("s")), is("t", true));
        assert_eq!(of(Some(3), None, Some("s")), is("s", true));
        assert_eq!(of(Some(1), Some("t"), None), is("t", true));
        assert_eq!(of(None, None, Some("")), is("b", false));
        assert_eq!(of(None, None, None), is("b", false));
    }

    #[test]
    fn the_pointer_keeps_merges_no_longer_told_of() {
        let (old, new) = (merge("old", None, None), merge("new", None, None));
        let count = |merges: &[&LandedMerge], until_ms| LandedCount {
            into: "main".into(),
            merges: merges.iter().map(|m| (*m).clone()).collect(),
            until_ms,
            kept: false,
        };
        let kept = Kept {
            host: HostId::Local,
            worktree: WorktreeRef {
                project: ProjectId("p".into()),
                path: "/r".into(),
            },
            count: count(&[&old], Some(5)),
        };
        let told = || Some(count(&[&new], Some(9)));
        let on = kept.with(None, Rest::On).unwrap();
        assert_eq!((on.merges, on.until_ms), (vec![old.clone()], None));
        let on = kept.with(told(), Rest::On).unwrap();
        assert_eq!(on.merges, [old.clone(), new.clone()]);
        assert_eq!(kept.with(told(), Rest::Ended(7)), told());
        let lingers = count(&[&old], Some(7 + LINGER_MS));
        assert_eq!(kept.with(None, Rest::Ended(7)), Some(lingers));
        assert_eq!(kept.with(None, Rest::Off), None);
    }
}
