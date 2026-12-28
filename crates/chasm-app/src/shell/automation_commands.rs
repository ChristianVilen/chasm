//! Carries out what the user does with an automation ([`Act`]), and closes
//! the page of one that was deleted.

use chasm_protocol::{
    ActResult, Action, AutomationRow, Created, FetchBody, FetchReq, ProjectKind, Rejection,
};
use chasm_ui::tip::Beside as _;
use gpui::{
    App, AppContext as _, ClickEvent, Context, Div, Entity, InteractiveElement as _,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription,
    div, prelude::FluentBuilder as _,
};

use super::automation_draft::Draft;
use super::automation_editor::{
    AutomationEditor, DiscardChanges, Event, MachineChoice, ProjectChoice, Told,
};
use super::toasts::ToastAction;
use super::{Notice, PendingSheet, Shell, WindowEvent};
use crate::actions::draft::describe;
use crate::chat::automations::{CardFacts, FromCard};
use crate::chat::{ChatView, ui};
use crate::hosts::{HostId, HostRegistry, Hosted};
use crate::icons::{Icon, icon};
use crate::sidebar::automation_acts::{self, Act};
use crate::sidebar::automations::{self, Offline};
use crate::sidebar::menu::MenuTarget;
use crate::sidebar::{SidebarEvent, SidebarModel};
use crate::style;
use crate::workspace::{AutomationKey, RunKey, Selection};

/// An editor the window holds.
pub(super) struct OpenEditor {
    pub view: Entity<AutomationEditor>,
    _events: Subscription,
}

/// The automation `selection` shows, if it shows one.
pub(super) fn of(selection: Option<Selection>) -> Option<AutomationKey> {
    match selection? {
        Selection::Automation { id, .. } => Some(id),
        _ => None,
    }
}

/// An automation's name in a toast, which keeps the words around it in view.
fn in_toast(name: &str) -> String {
    crate::chat::file_mention::shorten_middle(name, 32)
}

impl Shell {
    /// Why nothing can be done with this machine's automations now.
    pub(super) fn automations_offline(&self, cx: &App) -> Option<Offline> {
        if self.hub.read(cx).state().connected() {
            return None;
        }
        let host = self.host.id();
        Some(match host.is_local() {
            true => Offline::here(),
            false => {
                let reg = HostRegistry::try_global(cx).map(|reg| reg.read(cx));
                let why = reg.and_then(|reg| reg.away(host, cx));
                let why = why.unwrap_or_else(|| "isn't connected".into());
                Offline {
                    why: format!("{} {why}", self.machine(cx)),
                    server: true,
                    known_ms: reg.and_then(|reg| reg.entry(host)?.known_until()),
                }
            }
        })
    }

    pub(super) fn automation_blocked(
        &self,
        row: &AutomationRow,
        act: Act,
        cx: &App,
    ) -> Option<String> {
        automation_acts::blocked(
            act,
            row,
            &self.all,
            (self.automations_offline(cx).as_ref()).map(|o| o.why.as_str()),
        )
    }

    pub(super) fn do_with_automation(
        &mut self,
        id: AutomationKey,
        act: Act,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.all.automation(id) else {
            return self.hint("That automation was deleted.", cx);
        };
        if let Some(why) = self.automation_blocked(row, act, cx) {
            return self.hint(format!("{why}."), cx);
        }
        match act {
            Act::Edit => self.edit_automation(id, cx),
            Act::RunNow => self.run_automation(id, cx),
            Act::Pause => self.pause_automation(id, true, cx),
            Act::Resume => self.pause_automation(id, false, cx),
            Act::Delete => self.delete_automation(id, cx),
        }
    }

    /// Tells `chat` how the automations made in it are now.
    pub(super) fn tell_automation_cards(&self, chat: &Entity<ChatView>, cx: &mut Context<Self>) {
        let shown = chat.read(cx).automations_shown(cx).into_iter();
        let told = shown
            .filter_map(|id| Some((id, self.card_facts(self.all.automation(id)?, cx))))
            .collect();
        chat.update(cx, |chat, cx| chat.tell_automations(told, cx));
    }

    /// What a card in one of this machine's chats asks.
    pub(super) fn card_asks(
        &mut self,
        chat: &Entity<ChatView>,
        asks: &FromCard,
        cx: &mut Context<Self>,
    ) {
        match asks {
            FromCard::Listed => self.tell_automation_cards(chat, cx),
            FromCard::Open(id) => self.show_automation(*id, cx),
            FromCard::Do(id, act) => self.do_with_automation(*id, *act, cx),
        }
    }

    pub(super) fn host_name(&self, host: &HostId, cx: &App) -> String {
        match HostRegistry::try_global(cx) {
            _ if host.is_local() => crate::hosts::local_name_in_text().into(),
            Some(reg) => reg.read(cx).host_display_name(host).to_owned(),
            None => host.to_string(),
        }
    }

    /// When `row` runs, in words.
    pub(super) fn schedule_words(&self, row: &AutomationRow, cx: &App) -> String {
        let server = (!self.host.id().is_local()).then(|| self.machine(cx));
        automations::schedule(row, server.as_deref())
    }

    fn card_facts(&self, row: &AutomationRow, cx: &App) -> CardFacts {
        let now = crate::sidebar::now_ms();
        let offline = self.automations_offline(cx);
        let next = automations::Next::of(row, &self.all, offline.as_ref(), now);
        let project = automations::project_name(row, &self.all).map(str::to_owned);
        let place = automations::place_words(row, &self.all).map(str::to_owned);
        let acts = [Act::Edit, Act::RunNow, Act::pause_or_resume(row)];
        CardFacts {
            hub: self.hub.clone(),
            rev: row.rev,
            name: row.name.clone(),
            runs: self.schedule_words(row, cx),
            machine: self.machine(cx),
            place: project.into_iter().chain(place).collect(),
            harness: row.harness.display_name(),
            agent: automations::agent_words(row),
            next: match row.next_ms {
                _ if next.waits => next.text(),
                _ if row.paused.is_some() => "None while paused".into(),
                Some(_) if next.lead.is_empty() => next.text(),
                Some(at) => automations::when_title(at, now),
                None => "None".into(),
            },
            acts: acts
                .map(|act| (act, self.automation_blocked(row, act, cx)))
                .into(),
        }
    }

    pub(super) fn automation_editor(&self, id: AutomationKey) -> Option<&Entity<AutomationEditor>> {
        (self.automations.editors.get(&id)).map(|open| &open.view)
    }

    /// Whether an automation's editor is in the place of its page.
    pub(super) fn edits_page(&self) -> bool {
        of(self.loose).is_some_and(|id| self.automations.editors.contains_key(&id))
    }

    /// Shows the automation's editor in the place of its page, once chasmd
    /// told its prompt.
    fn edit_automation(&mut self, id: AutomationKey, cx: &mut Context<Self>) {
        if self.automations.editors.contains_key(&id) {
            return self.show_automation(id, cx);
        }
        let from = self.selected();
        self.automations.opening = Some(id);
        let what = FetchReq::Automation {
            automation: id.id(),
            before: None,
            limit: 1,
        };
        let this = cx.weak_entity();
        self.hub.clone().update(cx, |hub, _| {
            hub.fetch_then(what, this, move |shell: &mut Self, _, body, cx| {
                let wanted = shell.automations.opening.take_if(|o| *o == id).is_some();
                // Unless the user went elsewhere meanwhile.
                if !wanted || shell.selected() != from {
                    return;
                }
                match body {
                    Ok(FetchBody::Automation { automation }) => {
                        shell.open_editor(id, Draft::new(&automation), cx);
                        shell.show_automation(id, cx);
                    }
                    Err(e) => {
                        let why = crate::sheet::fetch_error(&e);
                        let text = format!("Couldn't open it to edit: {why}.");
                        shell.notice = Some(Notice::Failed(text));
                    }
                    Ok(_) => {}
                }
                cx.notify();
            });
        });
    }

    /// Shows the page of `id`, on the run it is at if that shows already.
    pub(super) fn show_automation(&mut self, id: AutomationKey, cx: &mut Context<Self>) {
        let here = self.loose.filter(|shown| of(Some(*shown)) == Some(id));
        let page = (self.all.automation(id)).and_then(|row| automations::page(row, &self.all));
        if let Some(page) = here.or(page) {
            self.show(page, cx);
        }
    }

    fn open_editor(&mut self, id: AutomationKey, draft: Draft, cx: &mut Context<Self>) {
        let told = self.told_editor(id, cx);
        let hub = self.hub.clone();
        let view = cx.new(|cx| AutomationEditor::new(draft, hub, told, cx));
        let events = cx.subscribe(&view, move |this, _, event: &Event, cx| match event {
            Event::Closed => this.close_editor(id, cx),
            Event::Deleted => this.tell_of_changes_left(id, cx),
            Event::AskToDiscard => {
                this.pending_sheet = Some(PendingSheet::DiscardAutomation(id));
                cx.notify();
            }
            Event::Saved(row) => {
                this.close_editor(id, cx);
                // Its page, which shows again, has what was saved.
                if of(this.loose) != Some(id) {
                    this.toast(format!("Saved “{}”", in_toast(&row.name)), None, cx);
                }
            }
            Event::Moved(to, row) => this.editor_moved(id, to, row, cx),
        });
        let open = OpenEditor {
            view: view.clone(),
            _events: events,
        };
        self.automations.editors.insert(id, open);
        view.update(cx, |editor, cx| editor.check(cx));
    }

    /// The editor moved the automation `id` to the machine `to`, where it is
    /// `row`: goes there with it.
    fn editor_moved(
        &mut self,
        id: AutomationKey,
        to: &HostId,
        row: &AutomationRow,
        cx: &mut Context<Self>,
    ) {
        let shown = of(self.loose) == Some(id);
        self.automations.deleting.insert(id, false);
        self.close_editor(id, cx);
        if shown && let (Some(shell), Some(id)) = (self.peers.get(to), AutomationKey::of(&row.id)) {
            // Its `Index` may tell of it only after this.
            let page = Selection::Automation { id, run: None };
            shell.update(cx, |shell, cx| {
                shell.automations.reopen = Some(page);
                shell.reopen_undone(cx);
            });
        }
        cx.emit(WindowEvent::Say {
            text: format!(
                "Moved “{}”\nto {}",
                in_toast(&row.name),
                self.host_name(to, cx)
            ),
            failed: false,
        });
    }

    /// Closes the editor of `id` with what is in it, and its page with it if
    /// the automation is gone.
    pub(super) fn close_editor(&mut self, id: AutomationKey, cx: &mut Context<Self>) {
        self.automations.editors.remove(&id);
        // Nothing is left to discard.
        let asks = (self.sheet.as_ref())
            .and_then(|(view, _)| view.clone().downcast::<DiscardChanges>().ok())
            .is_some_and(|asks| asks.read(cx).id == id);
        if asks {
            self.sheet = None;
            self.focus_selected = true;
        }
        if of(self.loose) == Some(id) {
            self.focus_selected = true;
            if self.model.automation(id).is_none() {
                if self.all.automation(id).is_none() {
                    // The editor said that it was deleted.
                    self.automations.deleting.insert(id, true);
                }
                self.close_gone_automation(id, cx);
            }
        }
        cx.notify();
    }

    /// Says that an automation with unsaved changes was deleted, unless its
    /// editor shows and says so.
    fn tell_of_changes_left(&mut self, id: AutomationKey, cx: &mut Context<Self>) {
        if of(self.loose) == Some(id) || !self.keeps_unsaved(id, cx) {
            return;
        }
        if let Some(editor) = self.automation_editor(id) {
            let name = editor.read(cx).draft().saved_name();
            let text = format!(
                "“{}” was deleted,\nwith unsaved changes here",
                in_toast(name)
            );
            self.toast(text, Some(ToastAction::ShowAutomationChanges(id)), cx);
        }
    }

    /// Shows the unsaved changes to an automation that is gone.
    pub(super) fn show_changes_left(&mut self, id: AutomationKey, cx: &mut Context<Self>) {
        if self.automations.editors.contains_key(&id) {
            self.show_loose(Selection::Automation { id, run: None }, cx);
        }
    }

    /// What the editor of an automation can choose on this machine, for one
    /// of `profile`.
    fn projects_to_choose(&self, profile: Option<&str>) -> Vec<ProjectChoice> {
        let own = profile.and_then(|id| self.all.profile(id));
        let harnesses = own.map_or(&self.all.harnesses, |p| &p.harnesses);
        (self.all.projects.iter())
            .filter(|p| p.profile.as_deref() == profile)
            .map(|p| ProjectChoice {
                id: p.id.clone(),
                name: p.name.clone(),
                git: p.kind == ProjectKind::Git,
                home: p.kind == ProjectKind::Home,
                root: p.root.clone(),
                harnesses: harnesses.clone(),
                last_harness: p.last_harness,
                url: p.github.as_ref().map(|github| github.url.clone()),
            })
            .collect()
    }

    /// Every machine an automation of `profile` can run on, with this one's
    /// `projects`.
    fn machines_to_choose(
        &self,
        profile: Option<&str>,
        projects: &[ProjectChoice],
        cx: &App,
    ) -> Vec<MachineChoice> {
        let Some(reg) = HostRegistry::try_global(cx) else {
            return Vec::new();
        };
        let reg = reg.read(cx);
        let machine = |host: HostId| {
            let own = host == *self.host.id();
            let projects = match self.peers.get(&host).filter(|_| !own) {
                Some(shell) => {
                    let shell = shell.read(cx);
                    // Another machine may set up other profiles.
                    let known = profile.is_some_and(|id| shell.all.profile(id).is_some());
                    let theirs = shell.profile.as_deref();
                    shell.projects_to_choose(if known { profile } else { theirs })
                }
                None if own => projects.to_vec(),
                None => Vec::new(),
            };
            MachineChoice {
                name: reg.host_display_name(&host).to_owned(),
                away: reg.away(&host, cx),
                host,
                projects,
            }
        };
        reg.host_ids().into_iter().map(machine).collect()
    }

    fn told_editor(&self, id: AutomationKey, cx: &App) -> Told {
        let row = self.all.automation(id);
        // Of the automation's own profile, which the window may not show.
        let profile = row
            .and_then(|row| self.all.projects.iter().find(|p| p.id == row.project))
            .map_or_else(|| self.profile.clone(), |p| p.profile.clone());
        let projects = self.projects_to_choose(profile.as_deref());
        Told {
            machines: self.machines_to_choose(profile.as_deref(), &projects, cx),
            row: row.cloned(),
            offline: self.automations_offline(cx).map(|o| o.why),
            machine: self.machine(cx),
            projects,
            config: self.app_config(cx),
        }
    }

    /// Whether the page of `id` stays though the automation is gone: with
    /// changes that would be lost, unless the user deleted it here.
    pub(super) fn keeps_unsaved(&self, id: AutomationKey, cx: &App) -> bool {
        !self.automations.deleting.contains_key(&id)
            && self
                .automation_editor(id)
                .is_some_and(|e| e.read(cx).unsaved())
    }

    /// Tells the editors what changed, takes up what the last window left
    /// unsaved, and lets go of an editor left without changes.
    pub(super) fn sync_editors(&mut self, cx: &mut Context<Self>) {
        if !self.automations.took_kept && self.loaded {
            self.automations.took_kept = true;
            for draft in crate::kept::take_automations(self.host.id(), cx) {
                if let Some(id) = AutomationKey::of(&draft.id) {
                    self.open_editor(id, draft, cx);
                }
            }
        }
        // One brought back can be deleted again.
        let all = &self.all;
        (self.automations.deleting).retain(|id, gone| match all.automation(*id) {
            Some(_) => !*gone,
            None => {
                *gone = true;
                true
            }
        });
        if self.automations.editors.is_empty() {
            return;
        }
        let switching = self.switch_pending();
        let shown = of(self.loose);
        (self.automations.editors)
            .retain(|id, open| switching || Some(*id) == shown || open.view.read(cx).unsaved());
        let open: Vec<_> = (self.automations.editors.iter())
            .map(|(id, open)| (*id, open.view.clone()))
            .collect();
        for (id, editor) in open {
            let told = self.told_editor(id, cx);
            editor.update(cx, |editor, cx| editor.tell(told, cx));
        }
    }

    /// The other machines' editors list this one and its projects.
    pub(super) fn tell_peers_editors(&self, cx: &mut Context<Self>) {
        for (_, shell) in self.peers.others(self.host.id()) {
            cx.defer(move |cx| {
                shell.update(cx, |shell, cx| {
                    if !shell.automations.editors.is_empty() {
                        shell.sync_editors(cx);
                    }
                });
            });
        }
    }

    /// The automations whose editors hold unsaved changes.
    pub(super) fn unsaved_keys(&self, cx: &App) -> Vec<AutomationKey> {
        let mut keys: Vec<_> = (self.automations.editors.keys().copied())
            .filter(|id| self.keeps_unsaved(*id, cx))
            .collect();
        keys.sort_unstable();
        keys
    }

    /// What is unsaved in the editors, for the next window.
    pub(super) fn unsaved_automations(&self, cx: &App) -> Vec<Draft> {
        let mut drafts: Vec<Draft> = (self.automations.editors.iter())
            .filter(|(id, _)| !self.automations.deleting.contains_key(id))
            .map(|(_, open)| open.view.read(cx).draft().clone())
            .filter(Draft::dirty)
            .collect();
        drafts.sort_by(|a, b| a.id.cmp(&b.id));
        drafts
    }

    fn automation_failed(&mut self, what: &str, reason: &Rejection, cx: &mut Context<Self>) {
        let why = describe(reason);
        self.say_failed(format!("Couldn't {what} it: {why}."), cx);
    }

    /// Says that something failed where the user sees it, though another
    /// machine's row in the sidebar asked for it.
    pub(super) fn say_failed(&mut self, text: String, cx: &mut Context<Self>) {
        if self.active_host {
            self.notice = Some(Notice::Failed(text));
            cx.notify();
        } else {
            cx.emit(WindowEvent::Say { text, failed: true });
        }
    }

    pub(super) fn run_automation(&mut self, id: AutomationKey, cx: &mut Context<Self>) {
        let action = Action::RunAutomation {
            automation: id.id(),
        };
        self.act_then(action, cx, move |shell, _, result, cx| match result {
            ActResult::Rejected { reason } => shell.automation_failed("run", &reason, cx),
            // Unless the user went elsewhere meanwhile.
            ActResult::Done {
                created: Some(Created::AutomationRun { run, .. }),
                ..
            } if of(shell.loose) == Some(id) => {
                let run = RunKey::of(&run);
                shell.show(Selection::Automation { id, run }, cx);
            }
            ActResult::Done { .. } => {}
        });
    }

    fn pause_automation(&mut self, id: AutomationKey, paused: bool, cx: &mut Context<Self>) {
        let action = Action::PauseAutomation {
            automation: id.id(),
            paused,
        };
        self.act_then(action, cx, move |shell, _, result, cx| {
            if let ActResult::Rejected { reason } = result {
                let what = if paused { "pause" } else { "resume" };
                shell.automation_failed(what, &reason, cx);
            }
        });
    }

    fn delete_automation(&mut self, id: AutomationKey, cx: &mut Context<Self>) {
        let Some(row) = self.all.automation(id) else {
            return;
        };
        let row = row.clone();
        let page = self.loose.filter(|shown| of(Some(*shown)) == Some(id));
        self.automations.deleting.insert(id, false);
        let action = Action::DeleteAutomation {
            automation: id.id(),
        };
        self.act_then(action, cx, move |shell, _, result, cx| match result {
            ActResult::Rejected { reason } => {
                shell.automations.deleting.remove(&id);
                shell.automation_failed("delete", &reason, cx);
            }
            ActResult::Done { .. } => shell.toast_deleted(id, &row, page, cx),
        });
    }

    /// Says why the page of the automation `row`, which is another
    /// profile's, closed.
    pub(super) fn toast_elsewhere(&mut self, row: &AutomationRow, cx: &mut Context<Self>) {
        let label = |id: Option<&str>| {
            let id = id.unwrap_or_default();
            let known = self.all.profile(id).map(|p| p.label.clone());
            known.unwrap_or_else(|| id.to_owned())
        };
        let (its, shown) = (
            label(row.profile.as_deref()),
            label(self.profile.as_deref()),
        );
        let name = in_toast(&row.name);
        let text = format!("Closed “{name}”:\nit is in the profile {its}, and {shown} shows now");
        self.toast(text, None, cx);
    }

    /// Says that the automation `row` was deleted, with an Undo that shows
    /// `page` again.
    fn toast_deleted(
        &mut self,
        id: AutomationKey,
        row: &AutomationRow,
        page: Option<Selection>,
        cx: &mut Context<Self>,
    ) {
        let name = row.name.clone();
        let said = in_toast(&name);
        let text = match row.waiting_runs().count() {
            0 => format!("Deleted “{said}”"),
            1 => format!("Deleted “{said}”.\nIts worktree with changes stays."),
            n => format!("Deleted “{said}”.\nIts {n} worktrees with changes stay."),
        };
        let undo = ToastAction::UndoDeleteAutomation {
            host: self.host.id().clone(),
            id,
            name,
            page,
        };
        match self.active_host {
            true => self.toast(text, Some(undo), cx),
            false => cx.emit(WindowEvent::Offer { text, undo }),
        }
    }

    pub(super) fn undo_delete_automation(
        &mut self,
        id: AutomationKey,
        name: String,
        page: Option<Selection>,
        cx: &mut Context<Self>,
    ) {
        let action = Action::UndoDeleteAutomation {
            automation: id.id(),
        };
        self.act_then(action, cx, move |shell, _, result, cx| match result {
            ActResult::Done { .. } => {
                shell.automations.deleting.remove(&id);
                shell.automations.reopen = page;
                shell.reopen_undone(cx);
            }
            ActResult::Rejected { reason } => {
                let text = match reason {
                    Rejection::Expired {} | Rejection::NotFound {} => {
                        format!("Too late to bring back “{name}”: it was deleted for good.")
                    }
                    reason => {
                        let why = describe(&reason);
                        format!("Couldn't bring back “{name}”: {why}.")
                    }
                };
                shell.say_failed(text, cx);
            }
        });
    }

    /// Shows the page an undone deletion closed, or that of an automation
    /// that was moved here, once the `Index` has it.
    pub(super) fn reopen_undone(&mut self, cx: &mut Context<Self>) {
        if let Some(page) = self.automations.reopen
            && of(Some(page)).is_some_and(|id| self.model.automation(id).is_some())
        {
            self.automations.reopen = None;
            match self.active_host {
                true => self.show(page, cx),
                false => cx.emit(WindowEvent::OpenOn(Hosted::new(
                    self.host.id().clone(),
                    page,
                ))),
            }
        }
    }

    /// Offers to undo the deletions between the models `before` and the one
    /// now, wherever they were asked for. The page of one closes with its own
    /// offer, unless changes there keep it.
    pub(super) fn offer_undo_of_deleted(&mut self, before: &SidebarModel, cx: &mut Context<Self>) {
        let has = |all: &SidebarModel, id: &chasm_protocol::ProjectId| {
            all.projects.iter().any(|p| p.id == *id)
        };
        let closes = |id| of(self.loose) == Some(id) && !self.keeps_unsaved(id, cx);
        let deleted: Vec<_> = (before.automations.iter())
            .filter_map(|row| Some((AutomationKey::of(&row.id)?, row)))
            .filter(|(id, row)| {
                let listed = self.all.automation(*id).is_some();
                let moves = (self.automation_editor(*id)).is_some_and(|e| e.read(cx).moves());
                // With its project it only left the lists.
                let hidden = has(before, &row.project) && !has(&self.all, &row.project);
                !(listed || moves || hidden)
                    && !closes(*id)
                    && !self.automations.deleting.contains_key(id)
            })
            .map(|(id, row)| (id, row.clone()))
            .collect();
        for (id, row) in deleted {
            self.toast_deleted(id, &row, None, cx);
        }
    }

    /// Leaves the page of the automation `id`, which the window lists no
    /// longer, for what was open before.
    pub(super) fn close_gone_automation(&mut self, id: AutomationKey, cx: &mut Context<Self>) {
        let page = self.loose.take();
        self.focus_selected = true;
        let shown = self.automations.shown.take();
        // One the window never showed has nothing to close.
        let Some(row) = shown.filter(|row| AutomationKey::of(&row.id) == Some(id)) else {
            return;
        };
        if let Some(row) = self.all.automation(id) {
            return self.toast_elsewhere(&row.clone(), cx);
        }
        if !self.automations.deleting.contains_key(&id) {
            self.toast_deleted(id, &row, page, cx);
        }
        if self.active_host && !self.page_open() {
            self.navigate_past(false, cx);
        }
    }

    /// The buttons of an automation's page.
    pub(super) fn automation_buttons(
        &self,
        id: AutomationKey,
        row: &AutomationRow,
        cx: &Context<Self>,
    ) -> Div {
        // Where the labelled ones would take a row of their own.
        let bare = self.main_narrow && self.compact_run();
        let button = |target: &'static str, act: Act| {
            let why = self
                .automation_blocked(row, act, cx)
                .map(SharedString::from);
            ui::button(target, "", ui::Tone::Secondary, why.is_none())
                .debug_selector(move || target.into())
                .relative()
                .children(crate::dev_control::maybe_target(|| target))
                .child(icon(act.icon(), style::icon::I11).text_color(style::muted()))
                .when(!bare, |b| b.child(act.label()))
                .when(why.is_none(), |b| {
                    b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.do_with_automation(id, act, cx);
                    }))
                })
                .when_some(
                    match why {
                        Some(why) if bare => Some(format!("{}: {why}", act.label()).into()),
                        why => why.or_else(|| bare.then(|| act.label().into())),
                    },
                    |b, why: SharedString| {
                        b.tooltip_beside(move |_, cx| crate::tooltip::text(why.clone(), cx))
                    },
                )
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(style::space::S6)
            .child(button("automation-edit", Act::Edit))
            .child(button("automation-run-now", Act::RunNow))
            .child(button("automation-pause", Act::pause_or_resume(row)))
            .child(
                ui::icon_button("automation-more", Icon::More, true)
                    .tooltip_beside(|_, cx| crate::tooltip::text("More", cx))
                    .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                        let at = chasm_ui::menu::press_position(event);
                        let menu = SidebarEvent::OpenMenu(MenuTarget::AutomationMore(id), at);
                        this.sidebar_event(menu, cx);
                    })),
            )
    }
}
