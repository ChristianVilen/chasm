//! What waits for the user over the commits: a rebase that stopped, and
//! changes a rebase set aside that aren't back; and the buttons that
//! discard a file or a hunk.

use chasm_protocol::SetAside;
use gpui::{Div, Rgba, Stateful};

use super::*;
use crate::chat::ui::{Tone, button, spinner};
use crate::icons::{Icon, icon};

/// A strip over the commits, tinted in `color`: `mark` and `title`, what
/// there is to know, and what to do.
fn strip(
    id: &'static str,
    color: Rgba,
    mark: AnyElement,
    title: String,
    says: String,
    buttons: Vec<AnyElement>,
) -> Div {
    div()
        .relative()
        .flex_none()
        .px(style::space::S12)
        .pt(style::space::S9)
        .pb(style::space::S10)
        .border_b_1()
        .border_color(style::border())
        .bg(style::mix(color, 0.09, style::bg()))
        .debug_selector(|| id.into())
        .children(crate::dev_control::maybe_target(|| id))
        .child(
            div()
                .flex()
                .items_center()
                .gap(style::space::S8)
                .ty(style::ty::UI)
                .text_color(style::strong())
                .child(div().flex_none().child(mark))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(title),
                ),
        )
        .when(!says.is_empty(), |d| {
            d.child(
                div()
                    .ml(style::r(22.))
                    .mt(style::space::S2)
                    .ty(style::ty::LABEL)
                    .text_color(style::text2())
                    .child(says),
            )
        })
        .when(!buttons.is_empty(), |d| {
            d.child(
                div()
                    .ml(style::r(22.))
                    .mt(style::space::S8)
                    .flex()
                    .flex_wrap()
                    .gap(style::space::S6)
                    .children(buttons),
            )
        })
}

/// The dev-control target of a control, whose name tells one that can't be
/// used now.
pub(super) fn control_target(id: &str, enabled: bool) -> Option<crate::dev_control::Target> {
    crate::dev_control::maybe_target(|| match enabled {
        true => id.to_owned(),
        false => format!("{id}-blocked"),
    })
}

/// What a strip's button looks like.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Look {
    Primary,
    Plain,
    Quiet,
}

/// A button of a strip, whose tooltip is why it is `blocked`, else `tip`.
fn strip_button(
    id: &'static str,
    label: impl Into<SharedString>,
    look: Look,
    blocked: Option<&Blocked>,
    tip: Option<String>,
) -> Stateful<Div> {
    let tone = match look {
        Look::Primary => Tone::Primary,
        _ => Tone::Secondary,
    };
    let enabled = blocked.is_none();
    let tip = blocked.map(|b| b.tip.clone()).or(tip);
    button(id, label, tone, enabled)
        .relative()
        .when(look == Look::Quiet, |d| {
            d.bg(gpui::transparent_black())
                .border_color(gpui::transparent_black())
                .text_color(style::muted())
        })
        .when(!enabled, |d| d.opacity(0.5))
        .when_some(tip, |d, tip| {
            d.tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
        })
        .children(control_target(id, enabled))
}

impl ChangesView {
    /// What waits for the user, over the commits.
    pub(in crate::changes) fn strips(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        match self.in_rebase() {
            true => self.rebase_strip(cx).into_iter().collect(),
            false => self.aside_strips(cx),
        }
    }

    /// The rebase that stopped.
    fn rebase_strip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let history = self.timeline.history()?;
        let rebase = history.rebase.as_ref()?;
        let base = (history.base.as_ref()).map_or("the base", |b| b.name.as_str());
        let id = "changes-rebase-stopped";
        if let Some(doing) = self.under_way() {
            let mark = spinner(style::icon::I14, style::wait());
            let mut title = doing;
            title[..1].make_ascii_uppercase();
            return Some(
                strip(id, style::wait(), mark, title, String::new(), Vec::new()).into_any_element(),
            );
        }
        let at = rebase.done as usize + 1;
        let of = at + rebase.left as usize;
        let conflicted = !rebase.conflicts.is_empty();
        let resolved = conflicted
            && rebase.conflicts.len() >= rebase.conflicts_total as usize
            && rebase.conflicts.iter().all(|c| c.resolved);
        let working = self.at_work();
        let resolving = working.filter(|_| self.was_asked());
        let blocked = self.blocked();
        let branch = history.branch.as_deref().unwrap_or("the branch");
        let abort = strip_button(
            "changes-rebase-abort",
            "Abort",
            Look::Quiet,
            blocked.as_ref(),
            Some(format!("Puts {branch} back as it was before the rebase")),
        )
        .when(blocked.is_none(), |d| {
            d.on_click(cx.listener(|this, _, _, cx| this.abort_rebase(cx)))
        })
        .into_any_element();
        let go_on = |cx: &mut Context<Self>| {
            strip_button(
                "changes-rebase-continue",
                "Continue rebase",
                Look::Primary,
                blocked.as_ref(),
                None,
            )
            .when(blocked.is_none(), |d| {
                d.on_click(cx.listener(|this, _, _, cx| this.continue_rebase(cx)))
            })
            .into_any_element()
        };
        let aside = self.aside_note();
        if resolving.is_none() && resolved {
            let left = match rebase.left {
                0 => "Read the result below, then finish the rebase.".to_owned(),
                n => format!(
                    "Read the result below, then carry on with the {} left.",
                    plural(n as usize, "commit", "commits")
                ),
            };
            let says = [Some(left), aside]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>();
            let mark = icon(Icon::StatusDone, style::icon::I14).text_color(style::run());
            return Some(
                strip(
                    id,
                    style::run(),
                    mark.into_any_element(),
                    "The conflict is resolved".into(),
                    says.join(" "),
                    vec![go_on(cx), abort],
                )
                .into_any_element(),
            );
        }
        let title = match (resolving, &rebase.commit) {
            (Some(name), _) => format!("{name} is resolving the conflicts"),
            (None, Some(_)) => format!("Rebase stopped at commit {at} of {of}"),
            (None, None) => "Rebase stopped between two commits".to_owned(),
        };
        let mut says = Vec::new();
        if resolving.is_some() && rebase.commit.is_some() {
            says.push(format!("At commit {at} of {of}."));
        }
        let left: Vec<String> = (rebase.conflicts.iter())
            .filter(|c| !c.resolved)
            .map(|c| c.path.clone())
            .collect();
        let unlisted = (rebase.conflicts_total as usize).saturating_sub(rebase.conflicts.len());
        if left.len() + unlisted > 0 {
            let named = timeline::files_named(&left, left.len() + unlisted);
            says.push(format!("{named} changed on {base} too."));
        }
        if rebase.done > 0 && resolving.is_none() {
            says.push(format!(
                "{} {} already moved over.",
                plural(rebase.done as usize, "commit", "commits"),
                if rebase.done == 1 { "is" } else { "are" }
            ));
        }
        says.extend(aside);
        let mut buttons = Vec::new();
        if conflicted {
            if resolving.is_none() {
                buttons.push(self.ask_button(cx));
            }
            buttons.push(
                strip_button(
                    "changes-rebase-edit",
                    "Open in editor",
                    Look::Plain,
                    None,
                    None,
                )
                .on_click(cx.listener(|this, _, _, cx| this.edit_conflict(cx)))
                .into_any_element(),
            );
        } else if resolving.is_none() {
            buttons.push(go_on(cx));
        }
        buttons.push(abort);
        let mark = match resolving {
            Some(_) => spinner(style::icon::I14, style::wait()),
            None => icon(Icon::Warn, style::icon::I14)
                .text_color(style::wait())
                .into_any_element(),
        };
        Some(strip(id, style::wait(), mark, title, says.join(" "), buttons).into_any_element())
    }

    /// Asks the agent comments go to, if there is one.
    fn ask_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let blocked = match self.recipient {
            Some(_) => self.blocked(),
            None => Some(Blocked {
                short: "no agent".into(),
                tip: "No agent is in this worktree to ask".into(),
            }),
        };
        let label = format!("Ask {} to resolve it", self.helper());
        let tip = self
            .recipient
            .as_ref()
            .map(|r| format!("Asks “{}”", r.title));
        strip_button(
            "changes-rebase-ask",
            label,
            Look::Primary,
            blocked.as_ref(),
            tip,
        )
        .when(blocked.is_none(), |d| {
            d.on_click(cx.listener(|this, _, _, cx| this.ask_to_resolve(cx)))
        })
        .into_any_element()
    }

    /// What the stopped rebase set aside comes back as it ends.
    fn aside_note(&self) -> Option<String> {
        let files = (self.acting.state.as_ref()?.set_aside.first()?).files.len();
        Some(format!(
            "The uncommitted changes in {} are set aside until it ends.",
            plural(files, "file", "files")
        ))
    }

    /// Opens a file in conflict in the editor, at the conflict.
    fn edit_conflict(&mut self, cx: &mut Context<Self>) {
        let Some((worktree, rebase)) =
            (self.worktree.clone()).zip(self.timeline.history().and_then(|h| h.rebase.as_ref()))
        else {
            return;
        };
        let shown = self.current().and_then(|i| self.files().get(i));
        let left = || rebase.conflicts.iter().filter(|c| !c.resolved);
        let file = left()
            .find(|c| shown.is_some_and(|f| f.path == c.path))
            .or_else(|| left().next())
            .or_else(|| rebase.conflicts.first());
        let Some(path) = file.map(|c| c.path.clone()) else {
            return;
        };
        let root = std::path::PathBuf::from(&worktree.path);
        let find = cx.background_executor().spawn({
            let path = path.clone();
            let root = root.clone();
            async move {
                let text = read_whole(&root, &path).ok()?;
                let at = text.lines.iter().position(|l| l.starts_with("<<<<<<<"))?;
                Some(at as u32 + 1)
            }
        });
        cx.spawn(async move |this, cx| {
            let line = find.await;
            this.update(cx, |_, cx| {
                cx.emit(ChangesEvent::EditAt(root.join(path), line, worktree))
            })
            .ok();
        })
        .detach();
    }

    /// Changes rebases set aside that aren't back.
    fn aside_strips(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(state) = self.acting.state.clone() else {
            return Vec::new();
        };
        // Those of a rebase chasmd runs now come back as it ends.
        if self.under_way().is_some_and(|what| what == "rebasing") {
            return Vec::new();
        }
        (state.set_aside.iter())
            .map(|aside| self.aside_strip(&state, aside, cx))
            .collect()
    }

    fn aside_strip(
        &self,
        state: &GitState,
        aside: &SetAside,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = aside.rebase;
        let clash = self.acting.clashes.get(&id);
        let title = format!(
            "Uncommitted changes in {} are set aside",
            plural(aside.files.len(), "file", "files")
        );
        let says = match clash {
            Some(files) => format!(
                "They are safe, but conflict with the commits there now in {}.",
                listed_names(files)
            ),
            None => format!("They are safe: {}.", listed_names(&aside.files)),
        };
        let blocked = self.blocked();
        let away = (state.branch.as_ref() != Some(&aside.branch)).then(|| Blocked {
            short: String::new(),
            tip: format!("They go back on {}, which isn't checked out", aside.branch),
        });
        let gone = (state.rebase != Some(id)).then(|| Blocked {
            short: String::new(),
            tip: "The branch changed since the rebase".into(),
        });
        let undo_why = (blocked.clone()).or(away.clone()).or(gone);
        let back_why = blocked.or(away);
        let marked = clash.is_some();
        let label = match marked {
            true => "Put back with conflict markers",
            false => "Put them back",
        };
        let undo = strip_button(
            "changes-aside-undo",
            "Undo the rebase",
            Look::Plain,
            undo_why.as_ref(),
            None,
        )
        .when(undo_why.is_none(), |d| {
            d.on_click(cx.listener(move |this, _, _, cx| {
                let undo = this.undoable_rebase(id);
                if let Some(undo) = undo {
                    this.undo(undo, cx);
                }
            }))
        })
        .into_any_element();
        let back = strip_button(
            "changes-aside-back",
            label,
            if marked { Look::Plain } else { Look::Primary },
            back_why.as_ref(),
            None,
        )
        .when(back_why.is_none(), |d| {
            d.on_click(cx.listener(move |this, _, _, cx| this.put_back(id, marked, cx)))
        })
        .into_any_element();
        let buttons = match marked {
            true => vec![undo, back],
            false => vec![back, undo],
        };
        let mark = icon(Icon::Warn, style::icon::I14).text_color(style::wait());
        strip(
            "changes-aside",
            style::wait(),
            mark.into_any_element(),
            title,
            says,
            buttons,
        )
        .into_any_element()
    }

    fn undoable_rebase(&self, id: ActionId) -> Option<GitUndo> {
        let said = self.acting.said.get(&id).cloned();
        Some(GitUndo {
            worktree: self.worktree.clone()?,
            id,
            rebase: true,
            said: said.unwrap_or_else(|| "The rebase".into()),
        })
    }
}

/// What discards a file or a hunk.
impl ChangesView {
    /// A 20px button that shows while the pointer is on `group`.
    fn discard_button(
        &self,
        id: String,
        group: &SharedString,
        blocked: Option<Blocked>,
        tip: &'static str,
        discard: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let enabled = blocked.is_none();
        let tip = blocked.map_or(tip.to_owned(), |b| b.tip);
        let own: SharedString = format!("{id}-own").into();
        let glyph = icon(Icon::Undo, style::icon::I12).text_color(match enabled {
            true => style::faint(),
            false => style::alpha(style::faint(), 0.5),
        });
        let button = div()
            .id(gpui::ElementId::Name(id.clone().into()))
            .relative()
            .group(own.clone())
            .flex_none()
            .size(style::height::H20)
            .flex()
            .items_center()
            .justify_center()
            .rounded(style::radius::R4)
            .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
            // Never a click on the row, which shows or folds the file.
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                if enabled {
                    discard(this, cx);
                }
            }))
            .when(enabled, |d| {
                d.cursor_pointer().hover(|d| d.bg(style::hover()))
            })
            .child(glyph.when(enabled, |i| {
                i.group_hover(own, |s| s.text_color(style::text()))
            }))
            .children(control_target(&id, enabled));
        Hover::revealed(button, group).into_any_element()
    }

    /// The button that discards the file at `index`, `place` telling the
    /// row in the list from the header over the diff.
    pub(in crate::changes) fn discard_file_button(
        &self,
        place: &str,
        index: usize,
        group: &SharedString,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let path = self
            .files()
            .get(index)
            .filter(|_| self.discards())?
            .path
            .clone();
        let worktree = self.worktree.clone()?;
        Some(self.discard_button(
            format!("changes-discard-{place}-{index}"),
            group,
            self.discard_blocked(index),
            "Discard changes",
            move |this, cx| this.discard_file(&worktree, &path, cx),
            cx,
        ))
    }

    /// The line over hunk `k` of the file at `index`.
    pub(in crate::changes) fn hunk_bar(
        &self,
        index: usize,
        k: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(source) = self.hunks_of(index) else {
            return div().h(style::height::H22).into_any_element();
        };
        let group: SharedString = format!("changes-hunk-{}-{index}-{k}", cx.entity_id()).into();
        let button = self.discard_button(
            format!("changes-discard-hunk-{index}-{k}"),
            &group,
            self.hunk_blocked(index, source, k),
            "Discard this part",
            move |this, cx| this.discard_hunk(index, k, cx),
            cx,
        );
        // The unchanged lines right above it are shown from here.
        let hidden = self.hidden_over(index, k);
        div()
            .w_full()
            .when(k > 0, |d| d.pt(style::space::S6))
            .child(
                div()
                    .group(group.clone())
                    .child(Hover::probe(group))
                    .relative()
                    .children(crate::dev_control::maybe_target(|| {
                        format!("changes-hunk-{index}-{k}")
                    }))
                    .w_full()
                    .h(style::height::H22)
                    .when(hidden.is_none(), |d| d.pl(style::space::S12))
                    .pr(style::space::S12)
                    .flex()
                    .items_center()
                    .gap(style::space::S8)
                    .bg(style::mix(style::panel2(), 0.55, style::bg()))
                    .ty(style::ty::CAPTION.code())
                    .text_color(style::faint())
                    .whitespace_nowrap()
                    .children(hidden.map(|hidden| self.show_more(index, hidden, cx)))
                    .child(
                        div()
                            .when(hidden.is_some(), |d| d.pl(style::space::S12))
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(source.name(k)),
                    )
                    .child(button),
            )
            .into_any_element()
    }
}
