//! The menus of the panel's header and of the timeline's rows, and
//! referring to what they are on in the chat.

use chasm_model::{CommitReference, GitReference};
use chasm_ui::menu::{MenuItem, MenuTrigger as _, anchored_menu, menu_panel};
use gpui::Point;

use super::*;
use crate::icons::Icon;
use crate::prefix::Cmd;
use crate::style::Pressable;

/// What a row's menu is for, or that of a commit's hash in a chat.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CommitMenu {
    pub reference: GitReference,
    pub commit: Option<MenuCommit>,
    /// It is the uncommitted changes', which can be discarded.
    pub discards: Option<Discards>,
    /// It is of a row, which the panel's keys and clicks act on.
    pub row: bool,
}

/// The commit a row's menu is for, when it is for one.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MenuCommit {
    pub worktree: WorktreeRef,
    pub hash: String,
    /// Its whole message.
    pub message: String,
    /// The remote has it; none if that isn't known.
    pub pushed: Option<bool>,
}

impl MenuCommit {
    fn new(worktree: WorktreeRef, commit: &HistoryCommit) -> Self {
        Self {
            worktree,
            hash: commit.oid.clone(),
            message: match commit.body.trim() {
                "" => commit.subject.clone(),
                body => format!("{}\n\n{body}", commit.subject),
            },
            pushed: None,
        }
    }
}

impl CommitMenu {
    /// The menu of `commit` where a chat names it.
    pub fn named(worktree: WorktreeRef, commit: &HistoryCommit) -> Self {
        Self {
            reference: GitReference::commit(commit.oid.clone(), &commit.subject),
            commit: Some(MenuCommit::new(worktree, commit)),
            discards: None,
            row: false,
        }
    }
}

/// What the header's menu does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HeaderPick {
    Undo,
    DiscardAll,
    ByTurn,
    CopyBranch,
    Refresh,
    Find,
    Keys,
}

impl ChangesView {
    /// How the chat names `row`.
    fn reference_of(&self, row: Row, cx: &App) -> Option<GitReference> {
        let shown = self.shown()?;
        if let Some(commit) = shown.commit_of(row) {
            return Some(GitReference::commit(commit.oid.clone(), &commit.subject));
        }
        self.reference_to(&shown.scope_of(row)?, cx)
    }

    /// How the chat names the changes of `scope`.
    fn reference_to(&self, scope: &ChangeScope, cx: &App) -> Option<GitReference> {
        let shown = self.shown_of(scope);
        let history = self.timeline.history();
        match scope {
            ChangeScope::Branch {} => Some(match history?.base.as_ref() {
                Some(base) => GitReference::since_base(&base.name),
                None => GitReference::uncommitted(),
            }),
            ChangeScope::Uncommitted {} => Some(GitReference::uncommitted()),
            ChangeScope::Turn { session, prompt } => {
                let turn = self.turn_made(*session, *prompt)?;
                let number = self.turn_number(&turn, cx);
                Some(GitReference::turn(*session, number, &turn.title))
            }
            ChangeScope::From { .. } => None,
            ChangeScope::Stopped {} => {
                let commit = history?.rebase.as_ref()?.commit.as_ref()?;
                Some(GitReference::commit(commit.oid.clone(), &commit.subject))
            }
            ChangeScope::Commits { .. } | ChangeScope::Since { .. } => {
                if let Some(commit) = self.unlisted(scope) {
                    return Some(GitReference::commit(commit.oid.clone(), &commit.subject));
                }
                let shown = shown?;
                let (new, old) = match shown.chosen() {
                    Chosen::Span(new, old) => (new, old),
                    Chosen::Other(row) => {
                        let commit = shown.commit_of(row)?;
                        return Some(GitReference::commit(commit.oid.clone(), &commit.subject));
                    }
                    _ => return None,
                };
                let at = |place: usize| {
                    let commit = shown.own().get(place.checked_sub(1)?)?;
                    Some(CommitReference::new(commit.oid.clone(), &commit.subject))
                };
                let newest = new.max(1);
                Some(GitReference::commits(
                    (old + 1 - newest) as u32,
                    at(old)?,
                    at(newest)?,
                    new == 0,
                ))
            }
        }
    }

    /// How the chat names `row`, or the range chosen if it is in it.
    fn reference_at(&self, row: Row, cx: &App) -> Option<GitReference> {
        let shown = self.shown()?;
        let range = match (shown.chosen(), shown.place_of(row)) {
            (Chosen::Span(new, old), Some(place)) => new < old && (new..=old).contains(&place),
            _ => false,
        };
        match range {
            true => self.reference_to(self.scope_picked(), cx),
            false => self.reference_of(row, cx),
        }
    }

    pub(super) fn refer_row(&mut self, row: Row, window: &mut Window, cx: &mut Context<Self>) {
        refer(self.reference_at(row, cx), window, cx);
    }

    /// Refers to what is chosen in the chat.
    pub(super) fn refer_chosen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        refer(self.reference_to(self.scope_picked(), cx), window, cx);
    }

    /// A press with the platform's key on what names what is chosen refers
    /// to it.
    pub(super) fn refer_press(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.modifiers.secondary(cx) {
            window.prevent_default();
            cx.stop_propagation();
            self.refer_chosen(window, cx);
        }
    }

    /// Opens the menu of `row`, choosing it unless it is in the range
    /// chosen.
    pub(super) fn open_commit_menu(&mut self, row: Row, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.pointed(Some(Area::List));
        let within = self.shown().is_some_and(|s| {
            matches!((s.chosen(), s.place_of(row)), (Chosen::Span(new, old), Some(place))
                if (new..=old).contains(&place))
        });
        if !within {
            self.choose(row, false, cx);
        }
        let Some(reference) = self.reference_at(row, cx) else {
            return;
        };
        let alone = row == Row::Work && reference == GitReference::uncommitted();
        let discards = alone.then(|| self.all_discards()).flatten();
        let commit = (self.shown())
            .filter(|_| matches!(reference, GitReference::Commit(_)))
            .and_then(|s| s.commit_of(row))
            .zip(self.worktree.clone())
            .map(|(commit, worktree)| MenuCommit {
                pushed: Some(commit.pushed),
                ..MenuCommit::new(worktree, commit)
            });
        cx.emit(ChangesEvent::CommitMenu(
            Box::new(CommitMenu {
                discards,
                reference,
                commit,
                row: true,
            }),
            at,
        ));
    }

    fn header_items(&self, cx: &App) -> Vec<MenuItem<HeaderPick>> {
        let history = self.timeline.history();
        let keyed = |label, pick, cmd| {
            MenuItem::action(label, pick)
                .when_some(crate::keymap::shortcut(cmd, cx), MenuItem::detail)
        };
        let turns = self.shown().is_some_and(|s| s.has_turns());
        let by_turn = match self.timeline_open() {
            true => "Group by turn",
            false => "Show commits by turn",
        };
        let branch = history.is_some_and(|h| h.branch.is_some());
        let diff = !self.items.is_empty();
        let blocked = self.blocked();
        let undo = match self.undoable() {
            Some(undo) => MenuItem::action(format!("Undo: {}", undo.said), HeaderPick::Undo)
                .enabled(blocked.is_none()),
            None => MenuItem::action("Nothing to undo", HeaderPick::Undo).enabled(false),
        };
        let undo = match &blocked {
            Some(why) => undo.detail(why.short.clone()),
            None => undo.detail(chasm_editor::by_platform!("⌘Z", "Ctrl+Z")),
        };
        let mut items = vec![
            undo,
            MenuItem::separator(),
            MenuItem::action(by_turn, HeaderPick::ByTurn)
                .detail("T")
                .checked(self.by_turn && turns)
                .enabled(turns),
            MenuItem::separator(),
        ];
        if self.discards() {
            items.push(
                MenuItem::action("Discard all uncommitted", HeaderPick::DiscardAll)
                    .enabled(blocked.is_none())
                    .when_some(blocked.map(|b| b.short), MenuItem::detail),
            );
        }
        items.extend([
            MenuItem::action("Copy branch name", HeaderPick::CopyBranch).enabled(branch),
            // The mark lies over the row and takes no room in it.
            MenuItem::action("Refresh", HeaderPick::Refresh).mark(|_| {
                div()
                    .absolute()
                    .inset_0()
                    .children(crate::dev_control::maybe_target(|| "changes-refresh"))
                    .into_any_element()
            }),
            keyed("Find in the diff", HeaderPick::Find, Cmd::Find).enabled(diff),
            MenuItem::separator(),
            MenuItem::action("Keys", HeaderPick::Keys).detail("?"),
        ]);
        items
    }

    fn header_picked(&mut self, pick: HeaderPick, window: &mut Window, cx: &mut Context<Self>) {
        self.timeline.menu_open = false;
        match pick {
            HeaderPick::Undo => {
                if let Some(undo) = self.undoable() {
                    self.undo(undo, cx);
                }
            }
            HeaderPick::DiscardAll => {
                if let Some(worktree) = self.worktree.clone() {
                    self.discard_all(&worktree, cx);
                }
            }
            HeaderPick::ByTurn => {
                let open = self.timeline_open();
                // Asked for with the list closed, it opens so grouped.
                if open || !self.by_turn {
                    self.toggle_by_turn(cx);
                }
                if !open {
                    self.toggle_timeline(cx);
                }
            }
            HeaderPick::CopyBranch => {
                if let Some(branch) = self.timeline.history().and_then(|h| h.branch.clone()) {
                    cx.emit(ChangesEvent::Copy(branch));
                }
            }
            HeaderPick::Refresh => {
                self.refresh(cx);
                self.read_review(cx);
            }
            HeaderPick::Find => self.open_find(None, window, cx),
            HeaderPick::Keys => self.show_keys(true, cx),
        }
        cx.notify();
    }

    /// The header's `…` and its menu.
    ///
    /// While what its Refresh asked GitHub for takes long, a ring turns in
    /// the button: there it moves nothing.
    pub(in crate::changes) fn header_more(&self, cx: &mut Context<Self>) -> gpui::Div {
        let reading = self.reading_again(cx);
        let ring = reading.then(|| {
            let ring = (div().absolute().inset_0().flex().items_center())
                .justify_center()
                .rounded(style::radius::R6)
                .bg(style::bg())
                .debug_selector(|| "changes-reading".into())
                .child(crate::chat::ui::spinner(style::icon::I14, style::muted()));
            chasm_ui::fade::once_slow("changes-reading", div(), ring)
        });
        let says = match reading {
            true => "Reading the review comments…",
            false => "More",
        };
        let owner = (cx.entity_id(), "changes-header-menu");
        let menu = self.timeline.menu_open.then(|| {
            let this = cx.entity().downgrade();
            let dismiss = this.clone();
            anchored_menu(
                menu_panel(
                    &self.header_items(cx),
                    move |pick: HeaderPick, window, cx| {
                        this.update(cx, |this, cx| this.header_picked(pick, window, cx))
                            .ok();
                    },
                    move |_, cx| {
                        dismiss
                            .update(cx, |this, cx| {
                                this.timeline.menu_open = false;
                                cx.notify();
                            })
                            .ok();
                    },
                )
                .owner(owner),
            )
            .id("changes-header-menu")
            .anchor(gpui::Anchor::TopLeft)
            .offset_y(style::r(4.))
        });
        div()
            .relative()
            .flex_none()
            .child(
                draw::bar_button("changes-more", Icon::More, style::icon::I14)
                    .cursor_pointer()
                    .tinted()
                    .children(ring)
                    .when(self.timeline.menu_open, |d| d.bg(style::hover()))
                    .tooltip_beside(move |_, cx| crate::tooltip::text(says, cx))
                    .on_menu_click(owner, {
                        let this = cx.entity().downgrade();
                        move |_, _, cx| {
                            this.update(cx, |this, cx| {
                                this.timeline.menu_open = true;
                                cx.notify();
                            })
                            .ok();
                        }
                    }),
            )
            .children(menu)
    }
}

/// Puts `reference` in the message being written in the chat.
fn refer(reference: Option<GitReference>, window: &mut Window, cx: &mut App) {
    if let Some(reference) = reference {
        window.dispatch_action(Box::new(crate::chat::ReferInChat(vec![reference])), cx);
    }
}
