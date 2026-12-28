//! Chats and terminals that were asked for and aren't on screen yet: a
//! server takes a while to open one, and what is typed meanwhile is for it.
//! Its view is there from the start and has the keys: a terminal's pane, or
//! for a chat a composer ([`NewChat`]). On a server it also shows at once,
//! where the chat or terminal will be. Once chasmd names what it opened the
//! pane attaches to it, and what the composer has goes to the chat, which
//! takes its place with the focus it had all along.
//!
//! On this machine a chat opens before the next key, so only terminals wait
//! here, off screen.

use chasm_protocol::SendMode;
use chasm_protocol::layout::{Axis, Side};

use super::run_command::Command;
use super::*;
use crate::chat::new_chat::{NewChat, Typed};
use crate::workspace::OpensId;

/// A chat or terminal asked for that isn't on screen yet.
pub(super) struct Opening {
    id: OpensId,
    /// The action that makes it, unless a layout edit does.
    asked: Option<ActionId>,
    /// What was asked for first is there, and the next thing asked for is
    /// this one.
    goes_on: bool,
    /// Where it opens, once known.
    worktree: Option<WorktreeRef>,
    ahead: Ahead,
    spot: Spot,
    /// What it runs first, of a terminal opened for that.
    runs: Option<Command>,
    /// The tabs of its worktree when it was asked for.
    tabs: Vec<WindowId>,
    keys: Keys,
    /// It couldn't be opened; the view only keeps the keys from going
    /// elsewhere.
    refused: bool,
}

/// What takes the keys for it.
enum Ahead {
    Terminal {
        /// Made by the first frame, which comes before the next key.
        pane: Option<Entity<TerminalPane>>,
        /// Which it is, once chasmd said so.
        terminal: Option<TerminalId>,
        /// The run it follows, of a terminal that ended.
        after: Option<RunSeq>,
    },
    Chat {
        view: Entity<NewChat>,
        session: Option<SessionId>,
        /// It starts without a draft, so nothing of it needs to be known
        /// before it gets one.
        blank: bool,
    },
}

/// Where it shows.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Spot {
    /// In a tab of its own.
    Tab,
    /// In a tab of its own, once it is there: until then the chat it was
    /// started from stays on screen ([`Passing`]).
    After,
    /// In the place of a pane.
    In(PaneId),
    /// Beside a pane of the tab that has `panes`.
    Beside {
        pane: PaneId,
        axis: Axis,
        side: Side,
        panes: Vec<PaneId>,
    },
}

/// A blank chat that stays on screen, as it was sent, until the chat of
/// the agent it started in a new worktree takes its place.
#[derive(Clone, Copy, Debug)]
pub(super) struct Passing {
    from: SessionId,
    to: SessionId,
}

/// Where the newest is drawn now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Stage {
    Tab,
    In(PaneId),
    Beside(PaneId, Axis, Side),
}

/// Whether something on its way has the keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Keys {
    /// Its worktree isn't the one shown.
    Unseen,
    /// The next frame gives them to it.
    Wanted,
    Held,
    /// The user went elsewhere.
    LetGo,
}

/// A chat to wait for: what it says meanwhile, and what is known of it.
pub(super) struct ChatAhead {
    pub says: String,
    pub session: Option<SessionId>,
    pub blank: bool,
    /// Its first prompt starts a worktree.
    pub once: bool,
}

impl ChatAhead {
    pub fn new(intent: &AgentIntent) -> Self {
        let worktree = match intent {
            AgentIntent::Chat
            | AgentIntent::Attach(_)
            | AgentIntent::Found(_)
            | AgentIntent::Behind => false,
            AgentIntent::NewWorktree => true,
            AgentIntent::Prefill(prefill) => prefill.worktree,
        };
        Self {
            says: "Starting a chat…".to_owned(),
            session: None,
            blank: true,
            once: worktree,
        }
    }

    /// One that has a conversation or a draft to load.
    pub fn of(says: impl Into<String>) -> Self {
        Self {
            says: says.into(),
            session: None,
            blank: false,
            once: false,
        }
    }
}

impl Shell {
    /// Whether what is asked of this machine takes long enough to answer
    /// for the window to show it before.
    pub(super) fn answers_late(&self) -> bool {
        #[cfg(test)]
        if self.late_for_test {
            return true;
        }
        !self.host.id().is_local()
    }

    /// Notes the chat or terminal `action` opens in view, if it does, whose
    /// name it returns. Any other action that changes what is shown takes
    /// the keys from the one on its way.
    pub(super) fn opens(
        &mut self,
        action: &LayoutAction,
        intent: &AgentIntent,
        cx: &mut Context<Self>,
    ) -> Option<OpensId> {
        if !workspace::changes_selection(action) {
            return None;
        }
        // Selecting its worktree brings it into view, as does showing the
        // pane it got.
        if let LayoutAction::SelectWorktree { worktree, .. } = action {
            match self.openings.last_mut() {
                Some(last) if last.worktree.as_ref() == Some(worktree) => {
                    if last.keys == Keys::Unseen {
                        last.keys = Keys::Wanted;
                    }
                }
                _ => self.stop_typing_ahead(cx),
            }
            return None;
        }
        let brings = self.brings(action, cx);
        // The chat on screen takes no keys, so even on this machine what is
        // typed until the next one shows waits for it here.
        let after = (self.passing).is_some_and(|h| brings == Some(Selection::Agent(h.to)));
        let late = self.answers_late() || after;
        if let Some(known) = brings
            && self.is_opening(known)
            && let Some(last) = self.openings.last_mut()
        {
            if let LayoutAction::OpenAgent { target, .. }
            | LayoutAction::Place { target, .. }
            | LayoutAction::SelectPane { target, .. } = action
            {
                last.worktree = Some(target.worktree.clone());
            }
            return (!workspace::selects(action)).then_some(last.id);
        }
        let ahead = match (action, brings) {
            (
                LayoutAction::Place {
                    resource: PlaceResource::Shell { .. } | PlaceResource::Command { .. },
                    ..
                },
                _,
            ) => Ahead::terminal(None),
            (
                LayoutAction::Place {
                    resource: PlaceResource::Agent { .. },
                    ..
                },
                _,
            ) if late => self.chat_ahead(ChatAhead::new(intent), cx),
            (LayoutAction::OpenAgent { .. } | LayoutAction::Place { .. }, Some(shows)) if late => {
                match shows {
                    Selection::Terminal(id) => Ahead::terminal(Some(id)),
                    Selection::Automation { .. } => return None,
                    Selection::Agent(id) => {
                        let name = sidebar::model::agent_name(self.all.agent(id));
                        let known = ChatAhead {
                            session: Some(id),
                            ..ChatAhead::of(format!("Opening {name}…"))
                        };
                        self.chat_ahead(known, cx)
                    }
                }
            }
            _ => {
                self.stop_typing_ahead(cx);
                return None;
            }
        };
        let (target, at) = match action {
            LayoutAction::Place { target, at, .. } => (target, Some(at)),
            LayoutAction::OpenAgent { target, .. } => (target, None),
            _ => return None,
        };
        let spot = match at {
            Some(Placement::Split {
                pane, axis, side, ..
            }) => self.beside(*pane, *axis, *side),
            _ if after => Spot::After,
            _ => Spot::Tab,
        };
        let worktree = target.worktree.clone();
        let shown = self.loose.is_none() && self.worktree.as_ref() == Some(&worktree);
        let id = self.add_opening(None, Some(worktree), ahead, spot, cx);
        if shown {
            self.type_in_newest(cx);
        }
        Some(id)
    }

    /// Shows `to`, the agent `from`'s draft was started as, in the place of
    /// `from`'s chat, which stays as it is until then.
    pub(super) fn pass_to(&mut self, from: SessionId, to: SessionId, cx: &mut Context<Self>) {
        self.passing = Some(Passing { from, to });
        self.show(Selection::Agent(to), cx);
        self.focus_selected = true;
        self.settle_passing(cx);
    }

    /// Lets go of the draft of [`Self::passing`] once its chat has
    /// given way, or the next one isn't coming: refused, or chasmd is away.
    pub(super) fn settle_passing(&mut self, cx: &mut Context<Self>) {
        let Some(Passing { from, to }) = self.passing else {
            return;
        };
        let waits = self.chat_in_view() == Some(from)
            && self.ops.showing(Selection::Agent(to))
            && !self.hub.read(cx).state().offline();
        if !waits {
            self.passing = None;
            self.actions.update(cx, |a, cx| a.let_go_used(from, cx));
            cx.notify();
        }
    }

    /// The chat or terminal known already that `action` brings into view.
    fn brings(&self, action: &LayoutAction, cx: &App) -> Option<Selection> {
        match action {
            LayoutAction::OpenAgent { session, .. } => Some(Selection::Agent(*session)),
            LayoutAction::Place {
                resource: PlaceResource::Existing { binding },
                ..
            } => Some(binding.into()),
            LayoutAction::SelectPane {
                target,
                window,
                pane,
                ..
            } => match self.hub.read(cx).view(&self.workspace) {
                Some((View::Workspace(view), _)) => (view.layouts.get(&target.worktree))
                    .and_then(|l| l.window(*window)?.root.binding(*pane))
                    .map(Selection::from),
                _ => None,
            },
            _ => None,
        }
    }

    /// Beside `pane` of the tab on screen.
    pub(super) fn beside(&self, pane: PaneId, axis: Axis, side: Side) -> Spot {
        let panes = (self.tab.as_ref())
            .map(|tab| tab.window.root.leaves().iter().map(|(p, _)| *p).collect())
            .unwrap_or_default();
        Spot::Beside {
            pane,
            axis,
            side,
            panes,
        }
    }

    fn chat_ahead(&mut self, chat: ChatAhead, cx: &mut Context<Self>) -> Ahead {
        let ChatAhead {
            says,
            session,
            blank,
            once,
        } = chat;
        let view = cx.new(|cx| NewChat::new(says.into(), once, cx));
        cx.observe(&view, |_, _, cx| cx.notify()).detach();
        Ahead::Chat {
            view,
            session,
            blank,
        }
    }

    /// Waits for the chat that action `asked` makes, on a server, in the
    /// worktree shown. Without an action, one is still to be asked for.
    pub(super) fn await_chat(
        &mut self,
        asked: Option<ActionId>,
        chat: ChatAhead,
        spot: Spot,
        cx: &mut Context<Self>,
    ) {
        if !self.answers_late() {
            return;
        }
        let ahead = self.chat_ahead(chat, cx);
        self.await_ahead(asked, ahead, spot, cx);
    }

    /// Waits for a terminal that opens once action `asked` is done, on a
    /// server.
    pub(super) fn await_terminal(&mut self, asked: ActionId, cx: &mut Context<Self>) {
        if self.answers_late() {
            self.await_ahead(Some(asked), Ahead::terminal(None), Spot::Tab, cx);
        }
    }

    /// Waits for the run of terminal `id` after `run`, on a server.
    pub(super) fn await_run(
        &mut self,
        asked: ActionId,
        id: TerminalId,
        run: RunSeq,
        cx: &mut Context<Self>,
    ) {
        if !self.answers_late() {
            return;
        }
        let of = Binding::Terminal { terminal: id };
        let pane = self.tab.as_ref().and_then(|tab| {
            let leaves = tab.window.root.leaves();
            leaves.into_iter().find(|(_, b)| **b == of).map(|(p, _)| p)
        });
        let ahead = Ahead::Terminal {
            pane: None,
            terminal: Some(id),
            after: Some(run),
        };
        self.await_ahead(Some(asked), ahead, pane.map_or(Spot::Tab, Spot::In), cx);
    }

    fn await_ahead(
        &mut self,
        asked: Option<ActionId>,
        ahead: Ahead,
        spot: Spot,
        cx: &mut Context<Self>,
    ) {
        let worktree = self.shown_worktree().cloned();
        self.add_opening(asked, worktree, ahead, spot, cx);
        // What came before the action it still waits for is itself.
        if asked.is_none()
            && let Some(last) = self.openings.last_mut()
        {
            last.goes_on = true;
        }
        self.type_in_newest(cx);
    }

    fn add_opening(
        &mut self,
        asked: Option<ActionId>,
        worktree: Option<WorktreeRef>,
        mut ahead: Ahead,
        spot: Spot,
        cx: &mut Context<Self>,
    ) -> OpensId {
        let last = (self.openings.iter())
            .position(|o| o.goes_on && o.ahead.is_chat() == ahead.is_chat())
            .map(|at| self.openings.remove(at));
        self.stop_typing_ahead(cx);
        match last {
            Some(last) => ahead.take_over(last.ahead, cx),
            None => {
                if let Ahead::Chat {
                    view, blank: true, ..
                } = &ahead
                    && let Some(unsent) = self.unsent.take()
                {
                    view.update(cx, |view, cx| view.absorb(&unsent, cx));
                }
            }
        }
        self.last_opening += 1;
        let id = OpensId(self.last_opening);
        let tabs = (worktree.as_ref())
            .and_then(|w| self.layout_of(w, cx))
            .map(|l| l.windows.iter().map(|w| w.id).collect())
            .unwrap_or_default();
        self.openings.push(Opening {
            id,
            asked,
            goes_on: false,
            worktree,
            ahead,
            spot,
            runs: None,
            tabs,
            keys: Keys::Unseen,
            refused: false,
        });
        cx.notify();
        id
    }

    pub(super) fn layout_of<'a>(
        &self,
        worktree: &WorktreeRef,
        cx: &'a App,
    ) -> Option<&'a chasm_protocol::layout::WorktreeLayout> {
        match self.hub.read(cx).view(&self.workspace) {
            Some((View::Workspace(view), _)) => view.layouts.get(worktree),
            _ => None,
        }
    }

    /// Gives the keys to what was just asked for, which the user is to see.
    pub(super) fn type_in_newest(&mut self, cx: &mut Context<Self>) {
        if let Some(last) = self.openings.last_mut()
            && last.keys == Keys::Unseen
        {
            last.keys = Keys::Wanted;
        }
        if self.typing_ahead() {
            if self.answers_late() {
                self.close_page(cx);
            }
            self.uncover_panes(cx);
            cx.notify();
        }
    }

    /// The user went elsewhere: what is on its way keeps what was typed,
    /// and takes no more.
    pub(super) fn stop_typing_ahead(&mut self, cx: &mut Context<Self>) {
        let (over, kept) =
            (std::mem::take(&mut self.openings).into_iter()).partition(|o| o.refused || o.goes_on);
        self.openings = kept;
        for opening in over {
            self.keep_unsent(opening, cx);
        }
        for opening in &mut self.openings {
            if opening.has_keys() {
                opening.keys = Keys::LetGo;
                opening.ahead.set_offstage(true, cx);
            }
        }
    }

    /// Keeps what was typed for a chat that couldn't be opened for the next
    /// new one.
    fn keep_unsent(&mut self, opening: Opening, cx: &mut Context<Self>) {
        let Ahead::Chat { view, .. } = opening.ahead else {
            return;
        };
        if view.read(cx).is_blank(cx) {
            return;
        }
        match &self.unsent {
            Some(unsent) => unsent.update(cx, |unsent, cx| unsent.absorb(&view, cx)),
            None => {
                view.update(cx, |view, cx| view.unsend(cx));
                self.unsent = Some(view);
            }
        }
    }

    /// Whether something on its way has the keys, or is about to.
    pub(super) fn typing_ahead(&self) -> bool {
        self.openings.last().is_some_and(Opening::has_keys)
    }

    /// Whether `selection` is what has the keys on its way, or is to.
    pub(super) fn is_opening(&self, selection: Selection) -> bool {
        (self.openings.last())
            .is_some_and(|o| o.keys != Keys::LetGo && o.ahead.known() == Some(selection))
    }

    /// Whether terminal `id`, which shows, is one asked for here, or may be:
    /// its layout comes just before chasmd says which it is.
    pub(super) fn may_be_opening(&self, id: TerminalId) -> bool {
        let shown = self.tab.as_ref().map(|tab| &tab.worktree);
        (self.openings.iter().filter(|o| !o.refused)).any(|o| match o.ahead {
            Ahead::Terminal {
                terminal: Some(terminal),
                ..
            } => terminal == id,
            Ahead::Terminal { terminal: None, .. } => {
                shown.is_some() && o.worktree.as_ref() == shown
            }
            Ahead::Chat { .. } => false,
        })
    }

    pub(super) fn opening_panes(&self) -> impl Iterator<Item = &Entity<TerminalPane>> {
        self.openings.iter().filter_map(|o| match &o.ahead {
            Ahead::Terminal { pane, .. } => pane.as_ref(),
            Ahead::Chat { .. } => None,
        })
    }

    #[cfg(test)]
    pub(super) fn opening_chat(&self) -> Option<&Entity<NewChat>> {
        self.openings.iter().rev().find_map(|o| match &o.ahead {
            Ahead::Chat { view, .. } => Some(view),
            Ahead::Terminal { .. } => None,
        })
    }

    /// The views that only take the keys, off screen.
    pub(super) fn offstage_views(&self) -> Vec<AnyElement> {
        let staged = self.stage().is_some();
        let last = self.openings.len().saturating_sub(1);
        (self.openings.iter().enumerate())
            .filter(|(i, _)| !(staged && *i == last))
            .filter_map(|(_, o)| o.ahead.element())
            .collect()
    }

    /// Where the newest on its way shows now, on a server.
    pub(super) fn stage(&self) -> Option<Stage> {
        let last = self.openings.last()?;
        if !self.answers_late()
            || !last.has_keys()
            || last.refused
            || matches!(last.ahead, Ahead::Terminal { pane: None, .. })
            || (last.spot == Spot::After && self.passing.is_some())
            || self.panes_covered()
            || self.launch_shown()
        {
            return None;
        }
        let Some(tab) = self.tab.as_ref().filter(|_| self.loose.is_none()) else {
            return Some(Stage::Tab);
        };
        let selected = tab.window.selected;
        let drawn = |pane: PaneId| {
            tab.window.root.binding(pane).is_some() && (!tab.window.zoomed || pane == selected)
        };
        Some(match &last.spot {
            Spot::In(pane) if drawn(*pane) => Stage::In(*pane),
            // Its own pane is there.
            Spot::Beside { panes, .. } if !panes.contains(&selected) => Stage::In(selected),
            Spot::Beside {
                pane, axis, side, ..
            } if drawn(*pane) => Stage::Beside(*pane, *axis, *side),
            _ => Stage::Tab,
        })
    }

    /// What is on [`Self::stage`].
    pub(super) fn staged(&self) -> AnyElement {
        let view = self.openings.last().and_then(|o| o.ahead.element());
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .children(view.map(|view| div().flex_1().min_h_0().child(view)))
            .into_any_element()
    }

    /// The worktree whose tab the newest on its way covers the tabs as.
    pub(super) fn staged_worktree(&self) -> Option<&WorktreeRef> {
        (self.stage() == Some(Stage::Tab))
            .then(|| self.openings.last()?.worktree.as_ref())
            .flatten()
    }

    /// The tab in the strip of `worktree` for the newest on its way, until
    /// chasmd's own is there: its mark and name.
    pub(super) fn staged_tab(
        &self,
        worktree: &WorktreeRef,
        cx: &App,
    ) -> Option<(Icon, &'static str)> {
        if self.staged_worktree() != Some(worktree) {
            return None;
        }
        let last = self.openings.last()?;
        let there = self
            .layout_of(worktree, cx)
            .is_some_and(|l| l.windows.iter().any(|w| !last.tabs.contains(&w.id)));
        (!there).then_some(match last.ahead {
            Ahead::Terminal { .. } => (Icon::Terminal, "terminal"),
            Ahead::Chat { .. } => (Icon::Agent, "New chat"),
        })
    }

    /// What the sidebar marks as shown: what is on its way, if that covers
    /// the tabs.
    pub(super) fn drawn_selection(&self) -> Option<Selection> {
        match self.stage() {
            Some(Stage::Tab) => self.openings.last().and_then(|o| o.ahead.known()),
            _ => self.selected(),
        }
    }

    /// chasmd named what it opened as `id`.
    pub(super) fn opened(&mut self, id: OpensId, what: Selection) {
        if let Some(opening) = self.openings.iter_mut().find(|o| o.id == id) {
            opening.ahead.name(what);
            if let (Some(command), Selection::Terminal(terminal)) = (&opening.runs, what) {
                self.run_splits.opened(terminal, command.clone());
            }
        }
    }

    /// The terminal asked for just now runs `command` first.
    pub(super) fn opens_to_run(&mut self, command: Command) {
        if let Some(opening) = self.openings.last_mut() {
            opening.runs = Some(command);
        }
    }

    /// chasmd made `session` for action `asked`, which shows next.
    pub(super) fn chat_made(&mut self, asked: ActionId, session: SessionId) {
        if let Some(opening) = self.openings.iter_mut().find(|o| o.asked == Some(asked)) {
            opening.ahead.name(Selection::Agent(session));
        }
    }

    /// Action `asked` is done, and what is asked for next is what it was
    /// for.
    pub(super) fn goes_on(&mut self, asked: ActionId) {
        if let Some(opening) = self.openings.iter_mut().find(|o| o.asked == Some(asked)) {
            opening.asked = None;
            opening.goes_on = true;
        }
    }

    /// What [goes on](Self::goes_on) is `selection` of `worktree`, which was
    /// there already and shows next.
    pub(super) fn goes_to(&mut self, selection: Selection, worktree: Option<&WorktreeRef>) {
        if let Selection::Agent(_) = selection
            && let Some(opening) = self.openings.iter_mut().find(|o| o.goes_on)
            && opening.ahead.is_chat()
        {
            opening.goes_on = false;
            opening.ahead.name(selection);
            opening.worktree = worktree.cloned().or(opening.worktree.take());
        }
    }

    /// The chat or terminal `worktree` shows once it is selected.
    pub(super) fn active_in(&self, worktree: &WorktreeRef, cx: &App) -> Option<Selection> {
        let layout = self.ops.picked(self.layout_of(worktree, cx)?);
        let window = layout.window(layout.active?)?;
        Some(window.root.binding(window.selected)?.into())
    }

    /// Action `asked` was refused.
    pub(super) fn ask_refused(&mut self, asked: ActionId, cx: &mut Context<Self>) {
        let of = self.openings.iter().find(|o| o.asked == Some(asked));
        if let Some(id) = of.map(|o| o.id) {
            self.open_refused(id, cx);
        }
    }

    /// What was to be asked for next won't be.
    pub(super) fn never_asked(&mut self, cx: &mut Context<Self>) {
        for opening in self.openings.iter_mut().filter(|o| o.goes_on) {
            opening.goes_on = false;
            opening.refuse(cx);
        }
    }

    /// `id` couldn't be opened. The keys stay off what shows again until the
    /// user goes there.
    pub(super) fn open_refused(&mut self, id: OpensId, cx: &mut Context<Self>) {
        let Some(opening) = self.openings.iter_mut().find(|o| o.id == id) else {
            return;
        };
        match opening.ahead {
            // It is there, without a tab: its draft takes what was typed.
            Ahead::Chat {
                session: Some(_), ..
            } => {
                self.focus_selected |= opening.has_keys();
                opening.keys = Keys::LetGo;
                opening.ahead.set_offstage(true, cx);
            }
            _ => opening.refuse(cx),
        }
        cx.notify();
    }

    /// Says after why a chat couldn't be opened that what was typed for it
    /// isn't lost.
    pub(super) fn say_unsent(&mut self, cx: &App) {
        let typed = (self.openings.iter().filter(|o| o.refused))
            .any(|o| matches!(&o.ahead, Ahead::Chat { view, .. } if !view.read(cx).is_blank(cx)));
        if typed && let Some(Notice::Failed(why)) = &mut self.notice {
            let end = if why.ends_with('.') { "" } else { "." };
            why.push_str(end);
            why.push_str(" The next new chat gets what you typed.");
        }
    }

    /// Has `pane`, of a terminal that couldn't be opened, keep the keys it
    /// has until the user goes elsewhere, and do nothing with them.
    pub(super) fn keep_keys_from(&mut self, pane: Entity<TerminalPane>, cx: &mut Context<Self>) {
        let Some(worktree) = self.worktree.clone() else {
            return;
        };
        let ahead = Ahead::Terminal {
            pane: Some(pane),
            terminal: None,
            after: None,
        };
        self.add_opening(None, Some(worktree), ahead, Spot::Tab, cx);
        if let Some(opening) = self.openings.last_mut() {
            opening.keys = Keys::Held;
            opening.refuse(cx);
        }
    }

    /// A pane for a terminal that is on its way. `None` for a server that
    /// has been removed or disconnected.
    pub(super) fn awaiting_pane(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<TerminalPane>> {
        use chasm_terminal_view::TerminalEndpoint;
        let endpoint = match self.host.id() {
            HostId::Local => TerminalEndpoint::local(self.paths.clone()),
            HostId::Remote(server) => {
                let registry = HostRegistry::try_global(cx)?;
                let config = registry.read(cx).remote_terminal_config(server, cx)?;
                TerminalEndpoint::remote(config).ok()?
            }
        };
        Some(cx.new(|cx| TerminalPane::awaiting(endpoint, window, cx)))
    }

    /// The pane with what was typed for shell `id` while it waited for its
    /// worktree's files, if anything was.
    pub(super) fn typed_pane(
        &mut self,
        id: TerminalId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<TerminalPane>> {
        let text = self.typed.remove(&id)?;
        let pane = self.awaiting_pane(window, cx)?;
        pane.update(cx, |pane, cx| {
            pane.set_offstage(false, cx);
            pane.type_text(&text, cx);
        });
        Some(pane)
    }

    /// Attaches the terminals on their way that run now, gives the chats
    /// there are now what was typed for them, puts those in view on screen,
    /// and gives the keys to the newest.
    pub(super) fn settle_opening(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.openings.is_empty() {
            return;
        }
        if self.panes_covered() {
            self.stop_typing_ahead(cx);
        }
        let visible = self.visible_terminals();
        for mut opening in std::mem::take(&mut self.openings) {
            if let Ahead::Terminal {
                pane: pane @ None, ..
            } = &mut opening.ahead
            {
                *pane = self.awaiting_pane(window, cx);
                if let (Some(pane), Some(command)) = (pane, &opening.runs) {
                    pane.update(cx, |pane, _| pane.run_first(command.text.clone()));
                }
            }
            if opening.refused {
                match opening.has_keys() {
                    true => self.openings.push(opening),
                    false => self.keep_unsent(opening, cx),
                }
                continue;
            }
            let settled = match opening.ahead {
                Ahead::Terminal { .. } => self.settle_terminal(&mut opening, &visible, window, cx),
                Ahead::Chat { .. } => self.settle_chat(&opening, cx),
            };
            if !settled {
                self.openings.push(opening);
            }
        }
        self.focus_opening(window, cx);
        let staged = self.stage().is_some();
        if self.answers_late()
            && let Some(last) = self.openings.last()
        {
            last.ahead.set_offstage(!staged, cx);
        }
    }

    fn focus_opening(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.holds_focus() || !self.active_host {
            return;
        }
        let parked = window.focused(cx).is_none_or(|f| f == self.focus);
        let Some(last) = self.openings.last_mut() else {
            return;
        };
        // Without a pane the window's own handle takes them, and no other.
        let handle = last.ahead.focus_handle(cx);
        let handle = handle.unwrap_or_else(|| self.focus.clone());
        let focused = handle.is_focused(window);
        match last.keys {
            Keys::Wanted => {}
            Keys::Held if !focused && (parked || self.focus_selected) => {}
            // The user clicked elsewhere.
            Keys::Held if !focused => return self.stop_typing_ahead(cx),
            Keys::Held => {
                self.focus_selected = false;
                return;
            }
            Keys::Unseen | Keys::LetGo => return,
        }
        last.keys = Keys::Held;
        self.focus_selected = false;
        window.focus(&handle, cx);
    }

    /// Whether a chat on its way has a session that can take what was typed.
    pub(super) fn delivering(&self) -> bool {
        (self.openings.iter()).any(|o| o.ahead.is_chat() && o.ahead.known().is_some())
    }

    /// Gives a chat there is now what was typed for it, in order; true once
    /// it has it all and takes the keys itself.
    fn settle_chat(&mut self, opening: &Opening, cx: &mut Context<Self>) -> bool {
        let Ahead::Chat {
            view,
            session: Some(session),
            blank,
        } = &opening.ahead
        else {
            return false;
        };
        let session = *session;
        if view.read(cx).is_composing(cx) {
            return false;
        }
        let chat = (self.chat_in_view() == Some(session))
            .then(|| self.selected_chat())
            .flatten()
            .filter(|c| c.read(cx).session() == session && c.read(cx).mode() == chat::Mode::Active)
            .cloned();
        let has_sent = view.read(cx).has_sent();
        let empty = view.read(cx).is_blank(cx);
        // What it was opened with comes first, and shows only in its view.
        let prepared = !self.pending_worktree_forms.contains(&session)
            && !self.pending_prefills.contains_key(&session)
            && !self.to_chat.waits_for(session);
        if (chat.is_none() && opening.has_keys()) || !(prepared || empty && !opening.has_keys()) {
            return false;
        }
        if let Some(chat) = &chat
            && !chat.read(cx).takes_typed(cx)
            && !(*blank && !has_sent)
        {
            return false;
        }
        let actions = self.actions.clone();
        let mut stuck = false;
        while view.read(cx).has_sent() {
            let waits = {
                let actions = actions.read(cx);
                actions.importing(session)
                    || actions.draft(session).is_some_and(|d| d.sending())
                    || !self.hub.read(cx).state().can_act()
            };
            if waits {
                return false;
            }
            let Some((typed, mode)) = view.update(cx, |view, _| view.next_sent()) else {
                break;
            };
            let attaches = !typed.files.is_empty();
            self.add_to_draft(session, typed, cx);
            if attaches {
                // It goes once its files are there.
                view.update(cx, |view, _| view.send_draft_next(mode));
                return false;
            }
            if !self.send_draft(session, chat.as_ref(), mode, cx) {
                // It stays in the composer, with all that follows it.
                stuck = true;
                view.update(cx, |view, cx| view.unsend(cx));
            }
        }
        let (mut typed, caret) = view.update(cx, |view, cx| view.take_rest(cx));
        let fresh = actions
            .read(cx)
            .draft(session)
            .is_none_or(|d| d.text().is_empty());
        let caret = fresh.then_some(caret);
        if stuck && !typed.text.is_empty() {
            typed.text.insert_str(0, "\n\n");
        }
        self.add_to_draft(session, typed, cx);
        if let Some(chat) = &chat {
            chat.update(cx, |chat, cx| chat.show_draft(caret, cx));
        }
        self.focus_selected |= opening.has_keys();
        true
    }

    /// Adds `typed` to the end of `session`'s draft.
    fn add_to_draft(&mut self, session: SessionId, typed: Typed, cx: &mut Context<Self>) {
        self.actions.update(cx, |actions, cx| {
            if !typed.text.is_empty() {
                let draft = actions.draft(session).map(|d| d.text().to_owned());
                let text = draft.unwrap_or_default() + &typed.text;
                actions.edited(session, &text, cx);
            }
            if !typed.dropped.is_empty() {
                actions.note_dropped(session, typed.dropped);
            }
            if !typed.files.is_empty() {
                actions.import(session, typed.files, cx);
            }
        });
    }

    fn send_draft(
        &mut self,
        session: SessionId,
        chat: Option<&Entity<ChatView>>,
        mode: SendMode,
        cx: &mut Context<Self>,
    ) -> bool {
        match chat {
            Some(chat) => chat.update(cx, |chat, cx| chat.send_draft(mode, cx)),
            None => (self.actions).update(cx, |actions, cx| actions.send(session, mode, cx)),
        }
    }

    /// Brings one terminal on its way up to date; true once it needs no
    /// more of that.
    fn settle_terminal(
        &mut self,
        opening: &mut Opening,
        visible: &[TerminalId],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Ahead::Terminal {
            pane,
            terminal: Some(id),
            after,
        } = &opening.ahead
        else {
            return false;
        };
        let (id, pane, after) = (*id, pane.clone(), *after);
        let focused = (pane.as_ref()).is_some_and(|p| p.focus_handle(cx).is_focused(window));
        let shows = visible.contains(&id);
        let runs = opening.runs.is_some();
        let used =
            |pane: &Entity<TerminalPane>| shows || focused || runs || pane.read(cx).has_ahead();
        let Some(pane) = pane.filter(used) else {
            // Its tab opens a view as any other's does.
            cx.defer_in(window, |_, _, cx| cx.notify());
            return true;
        };
        let selected = self.selected() == Some(Selection::Terminal(id));
        if let Some(after) = after {
            if self.all.shell(id).is_some_and(|row| row.run <= after) {
                return false;
            }
            if self.terminals.get(&id).is_some_and(|m| m.run <= after) {
                self.terminals.remove(&id);
            }
        }
        if !self.terminals.contains_key(&id) {
            let row = self.all.shell(id).map(|row| (row.run, &row.lifecycle));
            match row {
                Some((run, TerminalLifecycle::Running {})) => {
                    self.mount(id, run, false, Some(pane.clone()), window, cx);
                }
                // It starts once its worktree has its files: its own pane
                // shows what is typed until then.
                Some((_, TerminalLifecycle::Waiting {})) if !runs && (selected || !focused) => {
                    self.typed.insert(id, pane.read(cx).text_ahead());
                    self.focus_selected |= focused;
                    return true;
                }
                // The Index says when it runs.
                Some((_, TerminalLifecycle::Waiting {} | TerminalLifecycle::Starting {})) => {
                    return false;
                }
                None if !self.index_current(cx) => return false,
                Some(_) | None => {
                    opening.refuse(cx);
                    return false;
                }
            }
        }
        if !self.terminals.contains_key(&id) {
            return false;
        }
        // Off screen it keeps the keys it has until its tab shows.
        if shows || !focused {
            pane.update(cx, |pane, cx| pane.set_offstage(false, cx));
            self.focus_selected |= focused && selected;
            return true;
        }
        false
    }
}

impl Opening {
    fn has_keys(&self) -> bool {
        matches!(self.keys, Keys::Wanted | Keys::Held)
    }

    fn refuse(&mut self, cx: &mut App) {
        self.refused = true;
        self.asked = None;
        match &self.ahead {
            Ahead::Terminal {
                pane: Some(pane), ..
            } => pane.update(cx, |pane, cx| {
                pane.refuse(cx);
                pane.set_offstage(true, cx);
            }),
            Ahead::Terminal { .. } => {}
            Ahead::Chat { view, .. } => view.update(cx, |view, cx| {
                view.unsend(cx);
                view.set_offstage(true, cx);
            }),
        }
    }
}

impl Ahead {
    fn terminal(terminal: Option<TerminalId>) -> Self {
        Self::Terminal {
            pane: None,
            terminal,
            after: None,
        }
    }

    fn is_chat(&self) -> bool {
        matches!(self, Self::Chat { .. })
    }

    /// Takes the view of `last`, with what was typed in it.
    fn take_over(&mut self, last: Self, cx: &mut App) {
        match (self, last) {
            (Self::Terminal { pane, .. }, Self::Terminal { pane: last, .. }) => *pane = last,
            (Self::Chat { view, .. }, Self::Chat { view: last, .. }) => {
                last.update(cx, |last, cx| last.go_on_as(view, cx));
                *view = last;
            }
            _ => {}
        }
    }

    /// The chat or terminal it is, once known.
    fn known(&self) -> Option<Selection> {
        match self {
            Self::Terminal { terminal, .. } => terminal.map(Selection::Terminal),
            Self::Chat { session, .. } => session.map(Selection::Agent),
        }
    }

    fn name(&mut self, what: Selection) {
        match (self, what) {
            (Self::Terminal { terminal, .. }, Selection::Terminal(id)) => *terminal = Some(id),
            (Self::Chat { session, .. }, Selection::Agent(id)) => *session = Some(id),
            _ => {}
        }
    }

    fn element(&self) -> Option<AnyElement> {
        match self {
            Self::Terminal { pane, .. } => pane.clone().map(IntoElement::into_any_element),
            Self::Chat { view, .. } => Some(view.clone().into_any_element()),
        }
    }

    fn focus_handle(&self, cx: &App) -> Option<FocusHandle> {
        match self {
            Self::Terminal { pane, .. } => pane.as_ref().map(|p| p.focus_handle(cx)),
            Self::Chat { view, .. } => Some(view.read(cx).focus_handle(cx)),
        }
    }

    fn set_offstage(&self, offstage: bool, cx: &mut App) {
        match self {
            Self::Terminal { pane, .. } => {
                if let Some(pane) = pane {
                    pane.update(cx, |pane, cx| pane.set_offstage(offstage, cx));
                }
            }
            Self::Chat { view, .. } => view.update(cx, |view, cx| view.set_offstage(offstage, cx)),
        }
    }
}
