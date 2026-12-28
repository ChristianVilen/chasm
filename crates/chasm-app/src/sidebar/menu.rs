//! The sidebar's menus: snooze, wake and archive on an agent's line,
//! restore in the list of archived sessions, open in an editor or the file manager on
//! a worktree, a project's on its heading, the agents waiting in other
//! projects in focus mode, and the toast that undoes the last snooze or
//! archive.
//!
//! Items chasmd would refuse are disabled, with the reason where it fits;
//! chasmd still decides, and its refusals show as a notice.

use std::path::Path;

use chasm_model::config::{GithubAction, GithubLevel};
use chasm_model::{Harness, RunSeq, SessionId};
use chasm_protocol::{
    AttentionRank, GithubItem, HarnessRow, ProjectGithub, ProjectIcon, ProjectId, ProjectImage,
    ProjectKind, RunStop, SessionStatus, SnoozeUntil, StopState, WorktreeRef,
};
use chasm_ui::menu::{Leads, MenuItem, anchored_menu, menu_panel};
use chrono::{DateTime, Datelike, Duration, NaiveTime, TimeZone};
use gpui::{AnyElement, App, ClickEvent, Pixels, Point, Rgba, SharedString, Window, prelude::*};

use super::automation_acts::Act;
use super::model::{AgentRow, ProjectGroup};
use super::project_icon::Automatic;
use super::snooze_time::Unread;
use crate::actions::focus::{FocusOp, UndoOffer};
use crate::hosts::Hosted;
use crate::icons::Icon;
use crate::remote_ports::ServerPorts;
use crate::style;
use crate::workspace::AutomationKey;

/// What a menu does with a server's port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortPick {
    /// Opens its page in the browser of this machine.
    Open,
    /// Copies its page's address, as it works on this machine.
    CopyUrl,
    /// Copies `localhost:PORT`, as it works on this machine.
    CopyHost,
    /// Makes it reachable on this machine.
    Forward,
    /// Stops that.
    Stop,
}

/// What a menu item does, to which session or project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pick {
    /// Does that to the status bar item the menu is of.
    StatusBar(StatusPick),
    Act(SessionId, FocusOp),
    /// Does that to each session, as one batch that one undo undoes.
    ActAll(Vec<SessionId>, FocusOp),
    /// Asks for a time to snooze until, a level deeper in the menu.
    AnotherTime,
    /// Goes back from that.
    BackToSnoozes,
    /// Orders the sidebar so.
    Sort(chasm_model::config::SidebarSort),
    /// Discards the uncommitted changes of the worktree's file at that
    /// path, or all of them.
    Discard(WorktreeRef, Option<String>),
    /// Opens the menu's changed file whole in the changes panel.
    OpenWhole,
    /// Opens the session.
    Show(SessionId),
    /// Hands the session over to an agent of that harness.
    HandOver(SessionId, Harness),
    /// Restores the archived session of another machine than the one in
    /// view, on that machine.
    RestoreOn(Hosted<SessionId>),
    /// Opens History showing the archived sessions.
    BrowseArchived,
    /// Edits the session's name in its pane's header.
    Rename(SessionId),
    /// Copies the session's link, `chasm://session/<id>`, to paste into a
    /// chat or save.
    CopySessionLink(SessionId),
    /// Edits the project's display name in its sidebar heading.
    RenameProject(ProjectId),
    /// Mutes the project's banners and sounds, or unmutes them.
    MuteProject(ProjectId, bool),
    /// Lists the icons the project can have.
    ChangeIcon(ProjectId),
    /// Gives the project that icon, or one from its repository.
    SetIcon(ProjectId, Option<ProjectIcon>),
    /// Does that with the automation.
    Automation(AutomationKey, Act),
    /// Opens the list of emoji to choose from.
    ChooseEmoji(ProjectId),
    /// Asks for an image file to be the project's icon.
    ChooseIcon(ProjectId),
    /// Opens a chat asking an agent to give the project an icon.
    AskForIcon(ProjectId),
    /// Opens a chat asking an agent to set up the project's worktrees.
    SetUpWorktrees(ProjectId),
    /// Copies what chasmd knows of the session for a bug report.
    CopyDebugInfo(SessionId),
    /// Shows the side chat beside its parent again.
    ReopenSideChat(SessionId),
    /// Opens the menu's worktree elsewhere.
    OpenIn(OpenIn),
    /// Opens History on the sessions of this worktree.
    PastSessions(WorktreeRef),
    /// Asks to remove the menu's worktree.
    RemoveWorktree,
    /// Asks to remove these worktrees, chosen together.
    RemoveWorktrees(Vec<WorktreeRef>),
    /// Asks to merge the menu's worktree into its base, then remove it.
    MergeAndRemove,
    /// Rebases the menu's worktree onto its base.
    RebaseWorktree,
    /// Merges the menu's worktree into its base, keeping the worktree.
    MergeWorktree,
    UpdateMain,
    /// Lists the branches the menu's worktree can take as its base.
    ChangeBase,
    /// Makes the branch the base of the menu's worktree.
    SetBase(String),
    /// Sends `/pr` to the menu's worktree's agent, or starts one for it.
    CreatePullRequest,
    /// Copies a remote worktree's result into a new local review worktree.
    BringChangesBack,
    /// Lists the project's removed worktrees.
    RecentlyRemoved(ProjectId),
    /// Opens cleanup for the project's worktrees.
    CleanUp(ProjectId),
    /// The picker of its branches and pull requests.
    OpenBranch(ProjectId),
    /// Sets which of the project's issues and pull requests count as new;
    /// `None` follows the config.
    GithubLevel(ProjectId, Option<GithubLevel>),
    /// Lists the levels the project can have, in its menu's place.
    GithubLevels(ProjectId),
    /// Goes back to the project's menu from the one `Pick` led to.
    BackToProject(ProjectId, Box<Pick>),
    /// Opens the listed issue or pull request of that number on GitHub.
    OpenGithubItem(u64),
    /// Starts an agent on it.
    StartOnGithubItem(u64, Box<GithubAction>),
    /// Marks it as seen.
    SeeGithubItem(u64),
    /// Shows this worktree.
    GoToWorktree(WorktreeRef),
    /// Sets git up in the folder project's folder.
    SetUpGit(ProjectId),
    /// Starts an agent in the project's main worktree.
    NewAgent(ProjectId),
    /// Starts an agent in this worktree.
    NewAgentIn(WorktreeRef),
    /// Opens a shell in the project's main worktree.
    NewShell(ProjectId),
    /// Opens a shell in this worktree.
    NewShellIn(WorktreeRef),
    /// Opens this worktree's menu in the menu's place.
    WorktreeMenu(WorktreeRef),
    /// Forks the session from its latest reply.
    Fork(SessionId),
    /// Stops the session's running turn.
    StopTurn(SessionId),
    /// Lists the harnesses the session can be handed over to.
    HandOverMenu(SessionId),
    /// Asks which worktree the session moves to.
    MoveToWorktree(SessionId),
    /// Calls off the session's move, which waits for its turn to end.
    CancelMove(SessionId),
    /// Shows the session in a split to the right of its worktree's
    /// selected pane.
    OpenInSplit(SessionId),
    /// Archives and closes what the project has live; see
    /// [`super::close`].
    CloseProject(ProjectId),
    /// Stops listing a project that has no live work.
    RemoveFromSidebar(ProjectId),
    /// Moves the project a place up the sidebar, or down.
    StepProject(ProjectId, bool),
    /// Gives the project to that profile.
    MoveProject(ProjectId, String),
    /// Focus mode on that project, going to it; or, with none, off.
    Focus(Option<ProjectId>),
    /// Opens the Processes popover: the menu's worktree's, or every one.
    Processes(Option<WorktreeRef>),
    /// Stops flagging the job named by that process as running away.
    DismissRunaway {
        pid: i32,
        start_us: u64,
    },
    /// Stops the job named by that process, which runs `command`.
    StopJob {
        pid: i32,
        start_us: u64,
        command: String,
    },
    /// Opens the URL in the browser.
    OpenUrl(String),
    /// Opens the local page in the browser beside the session's chat.
    OpenBeside(SessionId, String),
    /// Does that with the port of the server the menu is of.
    ServerPort(u16, PortPick),
    /// Puts the text on the clipboard.
    Copy(String),
    /// Sends the comment in the changes panel by itself.
    SendOnly(crate::changes::OnlyThis),
    /// Puts a diff on the clipboard.
    CopyDiff(String),
    OpenDiff,
    /// Puts a commit's message on the clipboard.
    CopyMessage(String),
    /// Refers to changes in git in the chat's composer.
    Refer(chasm_model::GitReference),
    /// Puts the pixels of the image file at the path on the clipboard.
    CopyImage(std::path::PathBuf),
    /// Acts on the menu's terminal.
    Terminal(TerminalPick),
    /// Opens the project picker on a remote server.
    OpenRemoteProject(crate::hosts::ServerId),
    /// Copies a local Git repository to a remote server.
    CopyFromLocal(crate::hosts::ServerId),
    /// Explicitly disconnects a remote server.
    DisconnectServer(crate::hosts::ServerId),
    /// Reconnects a remote server.
    ReconnectServer(crate::hosts::ServerId),
    /// Opens Settings → Servers focused on a remote server.
    ServerSettings(crate::hosts::ServerId),
}

/// What a terminal's menu does to its terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalPick {
    Copy,
    /// Adds the selection to the draft of the menu's chat.
    AddToChat,
    /// Sends the selection to the menu's chat.
    SendToChat,
    CopyRecentContext,
    Paste,
    SelectAll,
    Clear,
    Find,
    Split(chasm_protocol::layout::Axis),
    Close,
}

/// The chat a terminal's selection is added to, chosen once: as its menu
/// opens or its command runs.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum AddTo {
    Chat {
        session: SessionId,
        title: String,
    },
    /// A new one, in the worktree if there is one.
    New(Option<WorktreeRef>),
}

impl AddTo {
    /// The longest title it says, in characters.
    const TITLE: usize = 32;

    /// The chat as a message names it: "'Fix login'".
    pub fn name(&self) -> String {
        match self {
            Self::Chat { title, .. } => {
                let line = title.split_whitespace().collect::<Vec<_>>().join(" ");
                format!("'{}'", chasm_model::shorten(&line, Self::TITLE))
            }
            Self::New(_) => "a new chat".to_owned(),
        }
    }
}

/// Sending a terminal's selection to its menu's chat, which is on screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SendItem {
    /// The key that does the same, as it is shown.
    pub key: Option<String>,
    /// Whether that chat takes messages now.
    pub enabled: bool,
}

/// Where a worktree opens outside Chasm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenIn {
    Editor,
    FileManager,
}

/// Where a menu opens.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum MenuTarget {
    NewTab(WorktreeRef),
    /// An agent's line or snoozed row.
    Session(SessionId),
    /// The lines of sessions chosen together, in the sidebar's order.
    Sessions(Vec<SessionId>),
    /// The field a snooze's time is typed in, a level deeper in the menu of
    /// a session or of those chosen together.
    SnoozeTime(Box<MenuTarget>),
    /// The archived sessions.
    Archived,
    /// The agents of a folded project that need the user.
    NeedsYou(ProjectId),
    /// A worktree's card or the header of an agent in it.
    Worktree(WorktreeRef),
    /// The branch rows of worktrees chosen together, in the sidebar's
    /// order.
    Worktrees(Vec<WorktreeRef>),
    /// The branches a worktree can take as its base.
    Base(WorktreeRef),
    /// The harness in an agent's header.
    Harness(SessionId),
    /// The side chats of an agent, in its header, whose panes were closed.
    SideChats(SessionId),
    /// A project, on its heading.
    Project(ProjectId),
    /// The icons a project can have.
    Icon(ProjectId),
    /// An automation's row.
    Automation(AutomationKey),
    /// What an automation's page has no button for.
    AutomationMore(AutomationKey),
    /// The emoji a project can have as its icon.
    Emoji(ProjectId),
    /// The agents waiting on the user outside the focused project.
    Elsewhere(ProjectId),
    /// Which issues and pull requests count as new, in the project's
    /// GitHub popover.
    GithubLevel(ProjectId),
    /// The same levels, a level deeper in the project's menu.
    ProjectGithubLevel(ProjectId),
    /// An issue or pull request the project's GitHub popover lists, by its
    /// number.
    GithubItem(ProjectId, u64),
    /// A job, by the process that names it: a runaway's chip, or a
    /// line's ports of one job.
    Process {
        pid: i32,
        start_us: u64,
    },
    /// The jobs listening on a line's ports, by the processes that name
    /// them.
    Jobs(Vec<(i32, u64)>),
    /// A terminal, at a link when `link`, with text selected when there is
    /// a chat to add it to.
    Terminal {
        id: chasm_model::TerminalId,
        link: Option<String>,
        selection: Option<AddTo>,
    },
    /// A web link in a chat, and the session whose browser can show it.
    WebLink {
        url: String,
        browser: Option<SessionId>,
    },
    /// A changed file, where one is listed.
    File(crate::file_actions::FileTarget),
    /// An image in a chat: the file holding its pixels, and the file the
    /// chat names, where it names one.
    Image {
        image: std::path::PathBuf,
        file: Option<crate::file_actions::FileTarget>,
    },
    /// A row of the changes panel's timeline.
    Commit(crate::changes::CommitMenu),
    /// A comment on a card of the changes panel.
    Comment(crate::changes::CommentMenu),
    /// The sidebar's order, at its sort button.
    Sort,
    /// Something in the status bar.
    StatusBar(chasm_config::BarEntry),
    /// A remote server's section header in the multi-host sidebar.
    RemoteHost(crate::hosts::ServerId),
}

/// What the menu of something in the status bar does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusPick {
    /// Opens its program in the editor.
    Open,
    Restart,
    /// Takes it out of the bar.
    TurnOff,
    /// Shows the settings of the bar.
    Settings,
}

/// What besides its row decides a session's items.
#[derive(Clone, Copy, Debug, Default)]
pub struct MenuCtx {
    /// chasmd takes actions now.
    pub can_act: bool,
    /// A snooze, archive or the like is on its way for it.
    pub pending: bool,
    /// The composer's prompt is on its way.
    pub sending: bool,
    /// What is on its way is an archive.
    pub archiving: bool,
}

impl MenuCtx {
    /// Why nothing can be done to the session now.
    pub fn unavailable(self) -> Option<&'static str> {
        if !self.can_act {
            Some("chasmd isn't available")
        } else if self.pending {
            Some("on its way")
        } else {
            None
        }
    }
}

/// Whether `row` can be archived now, as its menu would offer it.
pub fn can_archive(row: &AgentRow, cx: MenuCtx) -> bool {
    archive_why(row, cx).is_none()
}

/// Why `row` can't be archived now, as its menu says.
pub fn archive_why(row: &AgentRow, cx: MenuCtx) -> Option<&'static str> {
    cx.unavailable()
        .or_else(|| archive_blocker(row, cx.sending))
}

/// What marking `row` read or unread does now, as its menu offers it:
/// read while its finished turn is unread, unread once it is read.
pub fn read_op(row: &AgentRow) -> Option<FocusOp> {
    // Not for one set aside: its finish shows when it is back.
    if row.disposition.is_some() {
        return None;
    }
    let unread = row.effective.as_ref().map(|e| e.rank) == Some(AttentionRank::FinishedUnread);
    if unread {
        Some(FocusOp::MarkRead)
    } else if row.completed && row.effective.is_none() {
        Some(FocusOp::MarkUnread)
    } else {
        None
    }
}

/// Why `row`'s running agent process can't be stopped now, as its menu
/// says.
pub fn stop_why(row: &AgentRow, cx: MenuCtx, process: &AgentProcess) -> Option<String> {
    (cx.unavailable().map(str::to_owned))
        .or_else(|| (cx.sending).then(|| "prompt queued".to_owned()))
        .or_else(|| crate::resources::stop_blocker(row, None))
        .or_else(|| process.blocker.clone())
}

/// A timed snooze the menu offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preset {
    pub label: &'static str,
    /// When it ends, briefly.
    pub when: String,
    pub at_ms: i64,
}

/// The prototype's snoozes from `now`, in its time zone: in three hours,
/// this evening at 19:00 while that is more than an hour away, tomorrow
/// at 09:00 and, unless that is tomorrow, next Monday at 09:00.
pub fn presets<Tz: TimeZone>(now: &DateTime<Tz>) -> Vec<Preset> {
    let at = |days: i64, hour: u32| {
        let date = now.date_naive() + Duration::days(days);
        let time = NaiveTime::from_hms_opt(hour, 0, 0).expect("valid hour");
        // A time skipped by a clock change: now's time of day that many
        // days on.
        now.timezone()
            .from_local_datetime(&date.and_time(time))
            .earliest()
            .unwrap_or_else(|| now.clone() + Duration::days(days))
    };
    let time = |t: &DateTime<Tz>| t.naive_local().format("%-H:%M").to_string();
    let day_time = |t: &DateTime<Tz>| t.naive_local().format("%a %-H:%M").to_string();
    let preset = |label, t: DateTime<Tz>, when: String| Preset {
        label,
        when,
        at_ms: t.timestamp_millis(),
    };
    let soon = now.clone() + Duration::hours(3);
    let mut out = vec![preset("In 3 hours", soon.clone(), time(&soon))];
    let evening = at(0, 19);
    if evening.clone() - now.clone() > Duration::hours(1) {
        out.push(preset("This evening", evening.clone(), time(&evening)));
    }
    let tomorrow = at(1, 9);
    out.push(preset("Tomorrow", tomorrow.clone(), day_time(&tomorrow)));
    let to_monday = 7 - i64::from(now.weekday().num_days_from_monday());
    if to_monday > 1 {
        let monday = at(to_monday, 9);
        out.push(preset("Next week", monday.clone(), day_time(&monday)));
    }
    out
}

/// What the field a snooze's time is typed in says under it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TimeLine {
    Empty,
    /// Not a time so far, with more perhaps to come.
    Typing,
    /// The time understood, and its words.
    Until(i64, String),
    Refused(Unread),
}

/// The line under the field, then the way back to the menu it is in, which
/// names what is snoozed. `unavailable` says why nothing can be now.
pub fn time_menu(
    line: TimeLine,
    back: String,
    unavailable: Option<&'static str>,
    snooze: impl FnOnce(FocusOp) -> Pick,
) -> Vec<MenuItem<Pick>> {
    let said = |text: &str| disabled(text.to_owned(), None, Pick::AnotherTime);
    let line = match line {
        TimeLine::Empty => said("Type a time"),
        TimeLine::Typing => said("…"),
        TimeLine::Until(at_ms, words) => {
            let pick = snooze(FocusOp::Snooze(SnoozeUntil::Deadline { at_ms }));
            match unavailable {
                None => item(words, None, pick),
                Some(why) => disabled(words, Some(why.into()), pick),
            }
        }
        TimeLine::Refused(Unread::Unknown) => said("Not a time Chasm understands"),
        TimeLine::Refused(Unread::Either(a, b)) => said(&format!("Did you mean {a} or {b}?")),
        TimeLine::Refused(Unread::Past) => said("That time has passed"),
    };
    let back = item(back, None, Pick::BackToSnoozes);
    vec![
        line,
        separator(),
        marked(back, Icon::ChevronLeft).leads(Leads::Back),
    ]
}

/// The item after the timed snoozes that leads to the [`time_menu`].
fn another_time(enabled: bool) -> MenuItem<Pick> {
    MenuItem::action("Another time…", Pick::AnotherTime)
        .enabled(enabled)
        .leads(Leads::In)
}

/// What the snoozes of `row`'s menu are under.
pub fn snooze_heading(row: &AgentRow) -> &'static str {
    match row.snoozed() {
        true => "Snooze again until",
        false => "Snooze until",
    }
}

/// What the snoozes of `n` sessions chosen together are under.
pub fn snooze_all_heading(n: usize) -> String {
    format!("Snooze {n} until")
}

/// Why chasmd would refuse to archive the session now.
pub fn archive_blocker(row: &AgentRow, sending: bool) -> Option<&'static str> {
    if row.open_request.is_some() || row.status == (SessionStatus::Blocked {}) {
        Some("waiting for you")
    } else if row.status == (SessionStatus::Working {}) {
        Some("turn running")
    } else if sending {
        Some("prompt on its way")
    } else {
        None
    }
}

/// The label and color of a stop chasmd hasn't seen through.
pub fn stop_tag(stop: &RunStop) -> (&'static str, Rgba) {
    match stop.state {
        StopState::Stopping {} => ("stopping…", style::wait()),
        StopState::Failed { .. } => ("stop failed", style::fail()),
    }
}

pub(super) fn item(
    label: impl Into<SharedString>,
    detail: Option<String>,
    pick: Pick,
) -> MenuItem<Pick> {
    MenuItem::action(label, pick).when_some(detail, MenuItem::detail)
}

/// An item that can't be picked now: still an action, as one without
/// draws a separator.
pub(super) fn disabled(
    label: impl Into<SharedString>,
    detail: Option<String>,
    op: Pick,
) -> MenuItem<Pick> {
    MenuItem::action(label, op)
        .enabled(false)
        .when_some(detail, MenuItem::detail)
}

/// Gives an action item `glyph`. Context menus keep icons sparse: only a
/// menu's main actions carry one, those that make something (a new agent
/// or terminal, a split, a fork, a pull request) and the one that ends what
/// the menu is about (archive, remove, close). Copying, renaming, opening
/// elsewhere, snoozing, stopping and git operations stay plain. Rows
/// without an icon keep the leading column, so labels stay aligned.
pub fn marked<A>(item: MenuItem<A>, glyph: Icon) -> MenuItem<A> {
    item.icon(glyph.path(), 14.)
}

fn heading(label: impl Into<SharedString>) -> MenuItem<Pick> {
    MenuItem::heading(label)
}

fn separator() -> MenuItem<Pick> {
    MenuItem::separator()
}

/// What an agent's menu says of its process.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgentProcess {
    /// What stopping it frees, while it runs.
    pub frees: Option<u64>,
    /// Why it can't be stopped now, if it can't.
    pub blocker: Option<String>,
    /// Its runtime, while flagged as running away.
    pub flagged: Option<(i32, u64)>,
    /// The run whose process was sampled: the one a stop stops.
    pub run: Option<RunSeq>,
}

/// What an agent's menu says of where it shows and what is on its way
/// for it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionPlace {
    /// Why it can't open in a split now, if it can't.
    pub split_blocked: Option<&'static str>,
    /// A fork is on its way.
    pub forking: bool,
    /// Its move to another worktree waits for its turn to end.
    pub move_waits: bool,
    /// Why it can't move to another worktree now, if it can't.
    pub move_blocked: Option<String>,
    /// It is a worker's row under its lead, which stands for its worktree
    /// too: no branch row's menu removes that.
    pub worker: bool,
}

/// An agent's menu: mark its finished turn read or unread, open it in a
/// split, fork it, hand it over or move it to another worktree, rename, snoozes, wake while snoozed, stop
/// its turn or its process, archive, and for a worker's row under its lead
/// remove its worktree.
pub fn session_menu<Tz: TimeZone>(
    row: &AgentRow,
    cx: MenuCtx,
    process: &AgentProcess,
    place: &SessionPlace,
    now: &DateTime<Tz>,
) -> Vec<MenuItem<Pick>> {
    let id = row.id;
    let unavailable = cx.unavailable();
    let entry = |label: &'static str, detail: Option<String>, op: FocusOp| match unavailable {
        None => item(label, detail, Pick::Act(id, op)),
        Some(_) => disabled(label, detail, Pick::Act(id, op)),
    };
    let mut items = Vec::new();
    match read_op(row) {
        Some(op @ FocusOp::MarkRead) => items.push(entry("Mark as read", None, op)),
        Some(op) => items.push(entry("Mark as unread", None, op)),
        None => {}
    }
    if !items.is_empty() {
        items.push(separator());
    }
    let split = Pick::OpenInSplit(id);
    items.push(marked(
        match unavailable.or(place.split_blocked) {
            None => item("Open in split right", None, split),
            Some(why) => disabled("Open in split right", Some(why.into()), split),
        },
        Icon::SplitRight,
    ));
    let fork = Pick::Fork(id);
    let fork_why = unavailable
        .or_else(|| place.forking.then_some("on its way"))
        .or_else(|| {
            (row.harness == Harness::OpenCode && turn_running(row))
                .then_some("available when the agent is idle")
        })
        .or_else(|| nothing_to_carry(row).then_some("nothing to fork yet"));
    items.push(marked(
        match fork_why {
            None => item("Fork", None, fork),
            Some(why) => disabled("Fork", Some(why.into()), fork),
        },
        Icon::Fork,
    ));
    let hand = Pick::HandOverMenu(id);
    items.push(match unavailable {
        None => item("Hand over to…", None, hand),
        Some(why) => disabled("Hand over to…", Some(why.into()), hand),
    });
    let (label, pick) = match place.move_waits {
        true => ("Don't move to worktree", Pick::CancelMove(id)),
        false => ("Move to worktree…", Pick::MoveToWorktree(id)),
    };
    let why = (unavailable.map(str::to_owned)).or_else(|| place.move_blocked.clone());
    items.push(marked(
        match why {
            None => item(label, None, pick),
            Some(why) => disabled(label, Some(why), pick),
        },
        Icon::Branch,
    ));
    items.push(separator());
    items.push(match unavailable {
        None => item("Rename", None, Pick::Rename(id)),
        Some(why) => disabled("Rename", Some(why.into()), Pick::Rename(id)),
    });
    // The link is the session's ID, so it needs nothing of chasmd.
    items.push(item("Copy session link", None, Pick::CopySessionLink(id)));
    let copy = Pick::CopyDebugInfo(id);
    items.push(match cx.can_act {
        true => item("Copy debug info", None, copy),
        false => disabled(
            "Copy debug info",
            Some("chasmd isn't available".into()),
            copy,
        ),
    });
    items.push(separator());
    items.push(heading(snooze_heading(row)));
    items.extend(presets(now).into_iter().map(|p| {
        let until = SnoozeUntil::Deadline { at_ms: p.at_ms };
        entry(p.label, Some(p.when), FocusOp::Snooze(until))
    }));
    items.push(another_time(unavailable.is_none()));
    items.push(entry(
        "Until it needs you",
        None,
        FocusOp::Snooze(SnoozeUntil::UntilNeeded {}),
    ));
    items.push(entry(
        "Until I wake it",
        None,
        FocusOp::Snooze(SnoozeUntil::UntilWoken {}),
    ));
    items.push(separator());
    if row.snoozed() {
        items.push(entry("Wake", unavailable.map(Into::into), FocusOp::Wake));
    }
    if turn_running(row) {
        let stop = Pick::StopTurn(id);
        items.push(match unavailable {
            None => item("Stop turn", None, stop),
            Some(why) => disabled("Stop turn", Some(why.into()), stop),
        });
    }
    let stop = Pick::Act(id, FocusOp::StopAgent(process.run));
    items.push(match (super::has_process(row), process.frees) {
        (false, _) => disabled(
            "Agent not running",
            Some("starts when you send".into()),
            stop,
        ),
        (true, frees) => {
            let label = match frees {
                Some(b) => format!("Stop the agent's process · frees {}", crate::fmt::bytes(b)),
                None => "Stop the agent's process".to_owned(),
            };
            match stop_why(row, cx, process) {
                None => item(label, None, stop),
                Some(why) => disabled(label, Some(why), stop),
            }
        }
    });
    if let Some((pid, start_us)) = process.flagged {
        let pick = Pick::DismissRunaway { pid, start_us };
        items.push(match unavailable {
            None => item(
                "Don't flag its process",
                Some("until it restarts".into()),
                pick,
            ),
            Some(why) => disabled("Don't flag its process", Some(why.into()), pick),
        });
    }
    let archive = match archive_why(row, cx) {
        None => item(
            "Archive",
            // It leaves the list, restorable from the archived sessions;
            // without a process there is nothing to stop. Queued prompts
            // wait in its stash, which matters more to say.
            Some(match (row.queued, super::has_process(row)) {
                (0, true) => "stops the agent, hides the session".into(),
                (0, false) => "hides the session".into(),
                (1, _) => "stashes its queued prompt".into(),
                (n, _) => format!("stashes its {n} queued prompts"),
            }),
            Pick::Act(id, FocusOp::Archive),
        ),
        Some(why) => disabled("Archive", Some(why.into()), Pick::Act(id, FocusOp::Archive)),
    };
    items.push(marked(archive, Icon::Archive));
    if place.worker {
        let remove = Pick::RemoveWorktree;
        items.push(marked(
            match cx.can_act {
                true => item("Remove worktree…", None, remove),
                false => disabled(
                    "Remove worktree…",
                    Some("chasmd isn't available".into()),
                    remove,
                ),
            },
            Icon::Trash,
        ));
    }
    items
}

/// What the menu of an agent whose row stands for its worktree too, on
/// `branch`, ends with: starting things there, and the worktree's own menu.
pub fn beside_session(
    worktree: &WorktreeRef,
    branch: &str,
    can_start: bool,
) -> Vec<MenuItem<Pick>> {
    let startable = |label, pick| match can_start {
        true => item(label, None, pick),
        false => disabled(label, None, pick),
    };
    vec![
        separator(),
        heading(branch.to_owned()),
        marked(
            startable("New agent here", Pick::NewAgentIn(worktree.clone())),
            Icon::Agent,
        ),
        marked(
            startable("New shell here", Pick::NewShellIn(worktree.clone())),
            Icon::Terminal,
        ),
        item(
            "Worktree actions…",
            None,
            Pick::WorktreeMenu(worktree.clone()),
        ),
    ]
}

/// Those of the sessions chosen together whose finished turn is unread, to
/// mark read.
pub fn unread_of(rows: &[&AgentRow], cx: impl Fn(SessionId) -> MenuCtx) -> Vec<SessionId> {
    (rows.iter())
        .filter(|r| cx(r.id).unavailable().is_none() && read_op(r) == Some(FocusOp::MarkRead))
        .map(|r| r.id)
        .collect()
}

pub fn read_label(unread: usize) -> String {
    format!("Mark {unread} as read")
}

/// Archiving the sessions chosen together: those that can go now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Archival {
    pub sessions: Vec<SessionId>,
    /// How many are chosen.
    of: usize,
    /// Why the first of those left out can't go.
    pub why: Option<&'static str>,
}

impl Archival {
    pub fn of(rows: &[&AgentRow], cx: impl Fn(SessionId) -> MenuCtx) -> Self {
        let whys = rows.iter().map(|r| (r.id, archive_why(r, cx(r.id))));
        Self {
            sessions: (whys.clone().filter(|(_, why)| why.is_none()))
                .map(|(id, _)| id)
                .collect(),
            of: rows.len(),
            why: whys.filter_map(|(_, why)| why).next(),
        }
    }

    pub fn label(&self) -> String {
        match self.sessions.len() {
            k if k == 0 || k == self.of => format!("Archive {} sessions", self.of),
            k => format!("Archive {k} of {} sessions", self.of),
        }
    }

    fn item(self) -> MenuItem<Pick> {
        let (label, k) = (self.label(), self.sessions.len());
        let pick = Pick::ActAll(self.sessions, FocusOp::Archive);
        let entry = match (k, self.why) {
            (0, why) => disabled(label, why.map(Into::into), pick),
            (_, why) => item(label, why.map(|w| format!("{} {w}", self.of - k)), pick),
        };
        marked(entry, Icon::Archive)
    }
}

/// Removing the worktrees of rows chosen together: those that can go. A
/// main checkout or a folder project's folder can't, nor can a session
/// outside every worktree take one with it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Removal {
    pub worktrees: Vec<WorktreeRef>,
    /// What it leaves out, counted, if anything.
    pub skipped: Option<String>,
    /// How many there are, those left out included.
    of: usize,
}

impl Removal {
    /// Of `worktrees`, each listed once, and of `outside` sessions that are
    /// in none.
    pub fn of(worktrees: &[(&WorktreeRef, WorktreeKind)], outside: usize) -> Self {
        let count = |kind| worktrees.iter().filter(|(_, k)| *k == kind).count();
        let skipped: Vec<String> = [
            (count(WorktreeKind::Main), "main checkout", "main checkouts"),
            (
                count(WorktreeKind::Folder),
                "project folder",
                "project folders",
            ),
            (
                outside,
                "session outside a worktree",
                "sessions outside a worktree",
            ),
        ]
        .into_iter()
        .filter(|(k, ..)| *k > 0)
        .map(|(k, one, many)| crate::fmt::plural(k, one, many))
        .collect();
        Self {
            worktrees: (worktrees.iter())
                .filter(|(_, kind)| *kind == WorktreeKind::Linked)
                .map(|(w, _)| (*w).clone())
                .collect(),
            skipped: (!skipped.is_empty()).then(|| skipped.join(", ")),
            of: worktrees.len() + outside,
        }
    }

    pub fn label(&self) -> String {
        match self.worktrees.len() {
            0 => "Remove worktrees…".to_owned(),
            k if k == self.of => {
                format!("Remove {}…", crate::fmt::plural(k, "worktree", "worktrees"))
            }
            k => format!("Remove {k} of {} worktrees…", self.of),
        }
    }

    fn item(self, can_act: bool) -> MenuItem<Pick> {
        let (label, none) = (self.label(), self.worktrees.is_empty());
        let skips = self.skipped.map(|s| format!("skips {s}"));
        let pick = Pick::RemoveWorktrees(self.worktrees);
        let entry = match (none, can_act) {
            (true, _) => disabled(label, skips, pick),
            (_, false) => disabled(label, Some("chasmd isn't available".into()), pick),
            (_, true) => item(label, skips, pick),
        };
        marked(entry, Icon::Trash)
    }
}

/// What the workers' rows among the sessions chosen together add to their
/// menu.
#[derive(Clone, Debug, Default)]
pub struct ChosenWorkers {
    /// Every row chosen is one.
    pub all: bool,
    /// Removing the worktrees of the rows chosen, with a worker's among
    /// them.
    pub removal: Option<Removal>,
}

/// The menu of sessions chosen together: mark read, snooze or archive
/// each that its own menu would offer that for now, and remove their
/// worktrees with a worker's row among them. An archive or a removal
/// skips those that can't go, and says so.
pub fn chosen_menu<Tz: TimeZone>(
    rows: &[&AgentRow],
    workers: ChosenWorkers,
    cx: impl Fn(SessionId) -> MenuCtx,
    now: &DateTime<Tz>,
) -> Vec<MenuItem<Pick>> {
    let n = rows.len();
    let ready: Vec<SessionId> = (rows.iter())
        .filter(|r| cx(r.id).unavailable().is_none())
        .map(|r| r.id)
        .collect();
    let all = |op: FocusOp| Pick::ActAll(ready.clone(), op);
    let entry = |label: String, detail: Option<String>, op: FocusOp| match ready.is_empty() {
        false => item(label, detail, all(op)),
        true => disabled(label, Some("chasmd isn't available".into()), all(op)),
    };
    let mut items = vec![heading(match workers.all {
        true => crate::fmt::plural(n, "worker", "workers"),
        false => crate::fmt::plural(n, "session", "sessions"),
    })];
    let unread = unread_of(rows, &cx);
    if !unread.is_empty() {
        let label = read_label(unread.len());
        items.push(item(label, None, Pick::ActAll(unread, FocusOp::MarkRead)));
        items.push(separator());
    }
    items.push(heading(snooze_all_heading(n)));
    items.extend(presets(now).into_iter().map(|p| {
        let until = SnoozeUntil::Deadline { at_ms: p.at_ms };
        entry(p.label.into(), Some(p.when), FocusOp::Snooze(until))
    }));
    items.push(another_time(!ready.is_empty()));
    items.push(entry(
        "Until it needs you".into(),
        None,
        FocusOp::Snooze(SnoozeUntil::UntilNeeded {}),
    ));
    items.push(entry(
        "Until I wake it".into(),
        None,
        FocusOp::Snooze(SnoozeUntil::UntilWoken {}),
    ));
    items.push(separator());
    items.push(Archival::of(rows, &cx).item());
    if let Some(removal) = workers.removal {
        let can_act = rows.iter().all(|r| cx(r.id).can_act);
        items.push(removal.item(can_act));
    }
    items
}

/// Whether `row` is done with its work as far as the user goes: its last
/// turn completed, nothing of it runs, waits on the user or is armed to wake
/// it, and it can be archived. Not one set aside.
pub fn finished(row: &AgentRow, cx: MenuCtx) -> bool {
    let done = row
        .effective
        .as_ref()
        .is_none_or(|e| matches!(e.reason, chasm_protocol::AttentionReason::TurnCompleted {}));
    row.disposition.is_none()
        && row.completed
        && done
        && !row.last_turn_failed
        && row.queued == 0
        && row.armed.is_none()
        && row.subagents.is_empty()
        && row.setup.is_none()
        && can_archive(row, cx)
}

/// Adds to a project's menu, before its close, the archive of its
/// `finished` sessions as one batch.
pub fn with_finished(
    mut items: Vec<MenuItem<Pick>>,
    finished: Vec<SessionId>,
    can_act: bool,
) -> Vec<MenuItem<Pick>> {
    let label = "Archive finished sessions";
    let detail = match finished.len() {
        1 => "1 session".to_owned(),
        n => format!("{n} sessions"),
    };
    let entry = match (can_act, finished.is_empty()) {
        (false, _) => disabled(
            label,
            Some("chasmd isn't available".into()),
            Pick::ActAll(finished, FocusOp::Archive),
        ),
        (true, true) => disabled(
            label,
            Some("none finished".into()),
            Pick::ActAll(finished, FocusOp::Archive),
        ),
        (true, false) => item(
            label,
            Some(detail),
            Pick::ActAll(finished, FocusOp::Archive),
        ),
    };
    let at = items.len().saturating_sub(1);
    items.insert(at, marked(entry, Icon::Archive));
    items
}

/// A menu's line for `row`: its title, and for sessions of one title its
/// directory and harness too, never its ID.
fn label(rows: &[&AgentRow], row: &AgentRow) -> String {
    let twins = || rows.iter().filter(|r| r.title == row.title);
    if twins().count() < 2 {
        return row.title.clone();
    }
    let dir = crate::paths::basename(&row.cwd);
    if twins().all(|r| r.harness == row.harness) {
        format!("{} · {dir}", row.title)
    } else {
        format!(
            "{} · {} · {dir}",
            row.title,
            crate::harness::short_name(row.harness)
        )
    }
}

/// The agents waiting on the user, to open one: `rows` the most pressing
/// first, each with what it waits on.
pub fn needs_menu(project: &str, rows: &[&AgentRow], now_ms: i64) -> Vec<MenuItem<Pick>> {
    let mut items = vec![heading(format!("Waiting on you in {project}"))];
    items.extend(waiting_items(rows, now_ms));
    items
}

/// The side chats whose panes were closed, `rows` oldest first, listed
/// the newest first, to show one again: its status, and when it was last
/// active.
pub fn side_chats_menu(rows: &[&AgentRow], can_act: bool, now_ms: i64) -> Vec<MenuItem<Pick>> {
    let mut items = vec![heading("Closed side chats".to_owned())];
    // Numbered as they were started, when there are several.
    let numbered = rows.len() > 1;
    items.extend(rows.iter().enumerate().rev().map(|(i, row)| {
        let (glyph, color) = super::agent_glyph(Some(row));
        let label = match numbered {
            true => format!("{} {}", row.title, i + 1),
            false => row.title.clone(),
        };
        MenuItem::action(label, Pick::ReopenSideChat(row.id))
            .enabled(can_act)
            .detail(super::ago(row.changed_at_ms(), now_ms))
            .icon(glyph.path(), 14.)
            .icon_color(color)
    }));
    items
}

/// The agents waiting on the user in the projects other than the
/// focused one, under a heading per project, to open one.
pub fn elsewhere_menu(groups: &[super::focus::Waiting], now_ms: i64) -> Vec<MenuItem<Pick>> {
    let mut items = Vec::new();
    for (k, group) in groups.iter().enumerate() {
        if k > 0 {
            items.push(separator());
        }
        items.push(heading(group.name.to_owned()));
        items.extend(waiting_items(&group.agents, now_ms));
    }
    items
}

/// A row per agent waiting on the user: its status, title, what it waits
/// on and since when.
fn waiting_items<'a>(
    rows: &'a [&AgentRow],
    now_ms: i64,
) -> impl Iterator<Item = MenuItem<Pick>> + 'a {
    rows.iter().map(move |row| {
        let label = label(rows, row);
        let (glyph, color) = super::agent_glyph(Some(row));
        let age = row
            .effective
            .as_ref()
            .map(|e| super::ago(e.cause_ms, now_ms));
        MenuItem::action(label, Pick::Show(row.id))
            .icon(glyph.path(), 14.)
            .icon_color(color)
            .when_some(age, MenuItem::detail)
            .when_some(super::detail(row), MenuItem::subtitle)
    })
}

/// What a worktree is, for its menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorktreeKind {
    Main,
    Linked,
    /// A folder project's folder: no branch, and nothing to remove.
    Folder,
}

/// What a worktree's menu says of it.
#[derive(Clone, Copy, Debug)]
pub struct WorktreeMenu<'a> {
    pub kind: WorktreeKind,
    /// Its branch; `None` for a detached HEAD.
    pub branch: Option<&'a str>,
    /// The branch it merges into and rebases onto.
    pub base: Option<&'a str>,
    /// Agents and shells can start in it.
    pub can_start: bool,
    /// Why its branch can't be rebased now, besides being the main
    /// worktree's or detached.
    pub busy: Option<&'a str>,
    /// As `busy`, for merging it.
    pub merge_busy: Option<&'a str>,
    /// The remote branch a main checkout's branch tracks.
    pub upstream: Option<&'a chasm_protocol::UpstreamRow>,
    /// The URL of its branch's pull request, if it has one.
    pub pr: Option<&'a str>,
    /// The worktree lives on a remote server; local-only items are disabled
    /// and paths are never passed through local `$HOME` expansion.
    pub remote: bool,
    /// Why the editor doesn't open a server's worktree, if it doesn't.
    pub editor_blocked: Option<&'a str>,
}

pub fn new_tab_menu(
    worktree: &WorktreeRef,
    agent: Option<String>,
    terminal: Option<String>,
) -> Vec<MenuItem<Pick>> {
    vec![
        marked(
            item("New agent", agent, Pick::NewAgentIn(worktree.clone())),
            Icon::Agent,
        ),
        marked(
            item("New terminal", terminal, Pick::NewShellIn(worktree.clone())),
            Icon::Terminal,
        ),
    ]
}

/// A worktree's menu. A folder has no branch to copy, rebase, merge or
/// remove. Opening or copying it elsewhere doesn't depend on chasmd.
pub fn worktree_menu(worktree: &WorktreeRef, menu: WorktreeMenu) -> Vec<MenuItem<Pick>> {
    let WorktreeMenu {
        kind,
        branch,
        base,
        can_start,
        busy,
        merge_busy,
        upstream,
        pr,
        remote,
        editor_blocked,
    } = menu;
    let startable = |label, pick| match can_start {
        true => item(label, None, pick),
        false => disabled(label, None, pick),
    };
    let title = if remote {
        worktree.path.clone()
    } else {
        crate::paths::tilde(&worktree.path)
    };
    let local_only = |label: &str, how| match remote {
        true => disabled(label.to_owned(), Some("remote".into()), Pick::OpenIn(how)),
        false => item(label.to_owned(), None, Pick::OpenIn(how)),
    };
    let mut items = vec![
        heading(title),
        marked(
            startable("New agent", Pick::NewAgentIn(worktree.clone())),
            Icon::Agent,
        ),
        marked(
            startable("New shell", Pick::NewShellIn(worktree.clone())),
            Icon::Terminal,
        ),
        separator(),
        match editor_blocked {
            Some(why) => disabled(
                OPEN_IN_EDITOR,
                Some(why.to_owned()),
                Pick::OpenIn(OpenIn::Editor),
            ),
            None => item(OPEN_IN_EDITOR, None, Pick::OpenIn(OpenIn::Editor)),
        },
        local_only(crate::open_in::REVEAL, OpenIn::FileManager),
        item(
            if remote {
                "Copy remote path"
            } else {
                "Copy path"
            },
            None,
            Pick::Copy(worktree.path.clone()),
        ),
    ];
    // Local `chasm://` deep links only open local folders.
    if !remote && kind != WorktreeKind::Folder {
        items.push(link_item("Copy worktree link", &worktree.path));
    }
    let processes = item("Processes…", None, Pick::Processes(Some(worktree.clone())));
    if kind == WorktreeKind::Folder {
        items.push(processes);
        return items;
    }
    if remote {
        items.push(item("Bring changes back…", None, Pick::BringChangesBack));
    }
    let copy = match branch {
        Some(branch) => item("Copy branch name", None, Pick::Copy(branch.to_owned())),
        None => disabled(
            "Copy branch name",
            Some("detached".into()),
            Pick::Copy(String::new()),
        ),
    };
    let base_name = base.unwrap_or("its base");
    // The main worktree has no base, and a detached HEAD no branch.
    let branchless = match (kind, branch) {
        (WorktreeKind::Main, _) => Some("main"),
        (_, None) => Some("detached"),
        _ => None,
    };
    let landing = |label: String, busy, pick| match branchless.or(busy) {
        None => item(label, None, pick),
        Some(why) => disabled(label, Some(why.into()), pick),
    };
    items.push(copy);
    // The main worktree's are the project's, not those of a task.
    if kind == WorktreeKind::Linked {
        let past = Pick::PastSessions(worktree.clone());
        items.push(item("Past sessions", None, past));
    }
    items.extend([processes, separator()]);
    if let Some(upstream) = upstream {
        let label = format!("Update from {}", upstream.name);
        // An agent at work is asked about, not a reason not to.
        items.push(match merge_busy {
            Some(why) => disabled(label, Some(why.into()), Pick::UpdateMain),
            None => item(
                label,
                super::upstream::update_detail(upstream),
                Pick::UpdateMain,
            ),
        });
    }
    items.extend([
        landing(
            format!("Rebase onto {base_name}"),
            busy,
            Pick::RebaseWorktree,
        ),
        landing(
            format!("Merge into {base_name}"),
            merge_busy,
            Pick::MergeWorktree,
        ),
        marked(pull_request(pr, branchless, can_start), Icon::Pr),
        match branchless {
            None => item("Change base…", None, Pick::ChangeBase),
            Some(why) => disabled("Change base…", Some(why.into()), Pick::ChangeBase),
        },
        separator(),
        match branchless {
            None => item(
                format!("Merge into {base_name} and remove…"),
                None,
                Pick::MergeAndRemove,
            ),
            Some(why) => disabled(
                format!("Merge into {base_name} and remove…"),
                Some(why.into()),
                Pick::MergeAndRemove,
            ),
        },
        marked(
            if kind == WorktreeKind::Main {
                disabled(
                    "Remove worktree…",
                    Some("main".into()),
                    Pick::RemoveWorktree,
                )
            } else {
                item("Remove worktree…", None, Pick::RemoveWorktree)
            },
            Icon::Trash,
        ),
    ]);
    items
}

/// The menu of worktrees chosen together, each with what it is: copying
/// their paths, and removing those that can go. A main checkout or a
/// folder project's folder can't, and the item says how many it skips.
pub fn worktrees_menu(
    worktrees: &[(&WorktreeRef, WorktreeKind)],
    can_act: bool,
) -> Vec<MenuItem<Pick>> {
    let n = worktrees.len();
    let paths: Vec<&str> = worktrees.iter().map(|(w, _)| w.path.as_str()).collect();
    vec![
        heading(crate::fmt::plural(n, "worktree", "worktrees")),
        item(
            format!("Copy {n} paths"),
            None,
            Pick::Copy(paths.join("\n")),
        ),
        separator(),
        Removal::of(worktrees, 0).item(can_act),
    ]
}

/// "Open pull request" once the branch has one, else "Create pull
/// request…", which needs a branch of a linked worktree and an agent to
/// ask.
fn pull_request(pr: Option<&str>, branchless: Option<&str>, can_start: bool) -> MenuItem<Pick> {
    const CREATE: &str = "Create pull request…";
    match (pr, branchless) {
        (Some(url), _) => item("Open pull request", None, Pick::OpenUrl(url.to_owned())),
        (None, Some(why)) => disabled(CREATE, Some(why.into()), Pick::CreatePullRequest),
        (None, None) if !can_start => disabled(CREATE, None, Pick::CreatePullRequest),
        (None, None) => item(CREATE, None, Pick::CreatePullRequest),
    }
}

/// The icons `project` can have, the one it has checked. `automatic` is
/// what it shows without a choice, once known, and `picture` draws an image
/// once it is read.
pub fn icon_menu(
    project: &ProjectGroup,
    can_act: bool,
    automatic: Option<Automatic>,
    picture: impl Fn(&ProjectImage) -> Option<chasm_ui::menu::Picture>,
) -> Vec<MenuItem<Pick>> {
    let id = &project.id;
    let chosen = project.icon.as_ref();
    let set = |label: String, icon: Option<ProjectIcon>| {
        let checked = chosen == icon.as_ref();
        item(label, None, Pick::SetIcon(id.clone(), icon)).checked(checked)
    };
    let inside = |image: &ProjectImage| {
        let path = Path::new(&image.path);
        path.strip_prefix(&project.root)
            .unwrap_or(path)
            .to_path_buf()
    };
    let mut row = set("Automatic".into(), None);
    row.detail = automatic.map(|shown| match shown {
        Automatic::Image(image) => inside(image).to_string_lossy().into_owned().into(),
        Automatic::Letter => "first letter".into(),
        Automatic::House => "house".into(),
    });
    let mut emoji = item("Emoji…", None, Pick::ChooseEmoji(id.clone()));
    if let Some(ProjectIcon::Emoji { emoji: chosen }) = chosen {
        emoji = emoji.checked(true).detail(chosen.clone());
    }
    let mut items = vec![
        heading(format!("Icon of {}", project.name)),
        row,
        set("First letter".into(), Some(ProjectIcon::Letter {})),
        emoji,
    ];
    if !project.images.is_empty() {
        items.push(separator());
    }
    items.extend(project.images.iter().map(|image| {
        let inside = inside(image);
        let name = inside.file_name().unwrap_or_default().to_string_lossy();
        let dir = inside.parent().unwrap_or(Path::new("")).to_string_lossy();
        let icon = ProjectIcon::Image {
            path: image.path.clone(),
        };
        let row = set(name.into_owned(), Some(icon)).picture(picture(image));
        if dir.is_empty() {
            row
        } else {
            row.detail(dir.into_owned())
        }
    }));
    items.push(separator());
    // An image from elsewhere, which no row above is.
    let elsewhere = matches!(chosen, Some(ProjectIcon::Image { path })
        if !project.images.iter().any(|image| image.path == *path));
    items.push(item("Choose image…", None, Pick::ChooseIcon(id.clone())).checked(elsewhere));
    items.push(item(
        "Ask an agent to make one…",
        None,
        Pick::AskForIcon(id.clone()),
    ));
    for item in items.iter_mut().filter(|item| item.action.is_some()) {
        item.enabled = can_act;
    }
    items
}

/// The emoji `project` can have as its icon, the one it has checked. All
/// but a common few are left out until searched for.
pub fn emoji_menu(project: &ProjectGroup, can_act: bool) -> Vec<MenuItem<Pick>> {
    let choices = super::emoji::CHOICES.iter().map(|choice| {
        let icon = ProjectIcon::Emoji {
            emoji: choice.emoji.into(),
        };
        let checked = project.icon.as_ref() == Some(&icon);
        let pick = Pick::SetIcon(project.id.clone(), Some(icon));
        item(choice.name.clone(), None, pick)
            .emoji(choice.emoji)
            .words(choice.words.clone())
            .unlisted(!choice.common && !checked)
            .checked(checked)
            .enabled(can_act)
    });
    choices.collect()
}

/// The branches `branch` can take as its base, `base` checked, to pick
/// one.
pub fn base_menu(branches: &[String], branch: &str, base: Option<&str>) -> Vec<MenuItem<Pick>> {
    let mut items = vec![heading(format!("Base of {branch}"))];
    items.extend((branches.iter()).filter(|b| *b != branch).map(|b| {
        item(b.clone(), None, Pick::SetBase(b.clone())).checked(Some(b.as_str()) == base)
    }));
    if items.len() == 1 {
        items.push(disabled("No other branch", None, Pick::ChangeBase));
    }
    items
}

/// Whether `row` runs a turn: working, or waiting on the user within one.
pub fn turn_running(row: &AgentRow) -> bool {
    matches!(
        row.status,
        SessionStatus::Working {} | SessionStatus::Blocked {}
    )
}

/// Whether `row` has no conversation yet to fork or hand over.
fn nothing_to_carry(row: &AgentRow) -> bool {
    row.status == (SessionStatus::New {}) && !row.titled
}

/// The harnesses an agent's conversation can continue in, but its own:
/// each hands it over to a new agent of that harness in its worktree,
/// unless that harness can't run or the agent is busy.
pub fn handover_menu(
    row: &AgentRow,
    harnesses: &[HarnessRow],
    order: Option<&[Harness]>,
    cx: MenuCtx,
) -> Vec<MenuItem<Pick>> {
    let busy = if nothing_to_carry(row) {
        Some("nothing to carry yet")
    } else if row.open_request.is_some() || row.status == (SessionStatus::Blocked {}) {
        Some("waiting for you")
    } else if row.status == (SessionStatus::Working {}) {
        Some("turn running")
    } else {
        None
    };
    let busy = cx.unavailable().or(busy);
    let mut items = vec![heading("Continue in…")];
    for &harness in crate::harness::offered(order) {
        if harness == row.harness {
            continue;
        }
        let pick = Pick::HandOver(row.id, harness);
        let why = busy.map(str::to_owned).or_else(|| {
            let availability = crate::harness::availability(harnesses, harness);
            crate::harness::unavailable(harness, &availability).map(|(reason, _)| reason)
        });
        let glyph = match harness {
            Harness::Claude => Icon::Claude,
            Harness::Agy => Icon::Agy,
            Harness::OpenCode => Icon::OpenCode,
            Harness::Pi => Icon::Pi,
            Harness::Codex => Icon::Codex,
        };
        let entry = match why {
            None => item(harness.display_name(), None, pick),
            Some(why) => disabled(harness.display_name(), Some(why), pick),
        };
        items.push(entry.icon(glyph.path(), 14.));
    }
    items
}

/// A job's menu, from its runaway chip: what it is and uses, its
/// worktree's processes, and not flagging it.
/// A job's menu: what it uses, the Processes popover for `scope`, the
/// worktree it lists, opening or copying its ports, and not flagging it.
pub fn process_menu(
    all: &[chasm_protocol::Job],
    job: &chasm_protocol::Job,
    scope: Option<WorktreeRef>,
    server: Option<&ServerPorts>,
    can_act: bool,
    now_ms: i64,
) -> Vec<MenuItem<Pick>> {
    use crate::fmt::bytes;
    use crate::resources::{cpu, processes};
    let started = (job.start_us / 1000) as i64;
    let mut items = vec![
        heading(job.command.clone()),
        disabled(
            format!(
                "{} · {}",
                job.cpu5.or(job.cpu).map_or_else(|| "—".to_owned(), cpu),
                bytes(job.footprint)
            ),
            Some(match super::ago(started, now_ms).as_str() {
                "now" => format!("{} · started just now", processes(job)),
                ago => format!("{} · started {ago} ago", processes(job)),
            }),
            Pick::Processes(None),
        ),
        separator(),
        item("Processes…", None, Pick::Processes(scope)),
    ];
    let shared = crate::resources::shared_ports(all);
    let ports = crate::resources::ordered(crate::resources::line_ports(job, &shared).collect());
    if !ports.is_empty() {
        items.push(separator());
        items.extend(port_items(&ports, server));
    }
    let pick = Pick::DismissRunaway {
        pid: job.pid,
        start_us: job.start_us,
    };
    if job.runaway.is_some() {
        items.push(match can_act {
            true => item("Don't flag it", Some("until it restarts".into()), pick),
            false => disabled("Don't flag it", Some("chasmd isn't available".into()), pick),
        });
    }
    if crate::resources::stoppable(job) {
        // The menu's header already names the command, so the item says
        // only how many processes it stops, and which.
        let (label, which) = match job.procs.len() {
            0 | 1 => ("Stop process".to_owned(), format!("pid {}", job.pid)),
            n if job.owner == (chasm_protocol::JobOwner::Stray {}) => {
                (format!("Stop {n} processes"), String::new())
            }
            n => (format!("Stop {n} processes"), format!("group {}", job.pgid)),
        };
        let which = (!which.is_empty()).then_some(which);
        let pick = Pick::StopJob {
            pid: job.pid,
            start_us: job.start_us,
            command: job.command.clone(),
        };
        items.push(separator());
        items.push(
            match can_act {
                true => item(label, which, pick),
                false => disabled(label, Some("chasmd isn't available".into()), pick),
            }
            .danger(can_act),
        );
    }
    items
}

/// The menu of a line's ports that several jobs listen on: each job's
/// command and its ports, then the Processes popover for `scope`.
pub fn jobs_menu(
    all: &[chasm_protocol::Job],
    jobs: &[&chasm_protocol::Job],
    scope: Option<WorktreeRef>,
    server: Option<&ServerPorts>,
) -> Vec<MenuItem<Pick>> {
    let mut items = Vec::new();
    let shared = crate::resources::shared_ports(all);
    let ports = crate::resources::ordered(
        jobs.iter()
            .copied()
            .flat_map(|job| crate::resources::line_ports(job, &shared))
            .collect(),
    );
    for job in jobs {
        let own = ports.iter().filter(|p| p.job == (job.pid, job.start_us));
        let actions = port_items(own, server);
        if !actions.is_empty() {
            items.push(heading(job.command.clone()));
            items.extend(actions);
        }
    }
    if !items.is_empty() {
        items.push(separator());
    }
    items.push(item("Processes…", None, Pick::Processes(scope)));
    items
}

/// What a job's menu offers for each port it listens on: a web page
/// opens or its URL copies, anything else copies as `localhost:PORT`, and
/// one not yet probed offers both. A `server`'s are forwarded for it.
fn port_items<'a>(
    ports: impl IntoIterator<Item = &'a crate::resources::LinePort>,
    server: Option<&ServerPorts>,
) -> Vec<MenuItem<Pick>> {
    let mut items = Vec::new();
    for p in ports {
        if let Some(server) = server {
            items.extend(server_port_items(p, server));
            continue;
        }
        let host = p.raw_host();
        if !p.can_open() {
            items.push(item(
                format!("Copy {host}"),
                Some("not a web page".into()),
                Pick::Copy(host),
            ));
        } else {
            let url = p.external_url();
            let named = p.named_address();
            let address = named.unwrap_or(&host);
            items.push(item(
                format!("Open {address}"),
                None,
                Pick::OpenUrl(url.clone()),
            ));
            let detail = named.map(|_| format!(":{}", p.listener.port));
            items.push(item("Copy URL", detail.clone(), Pick::Copy(url)));
            if named.is_some() && p.raw_available {
                items.push(item(
                    format!("Open {host}"),
                    None,
                    Pick::OpenUrl(p.raw_url()),
                ));
                items.push(item("Copy localhost URL", detail, Pick::Copy(p.raw_url())));
            }
        }
    }
    items
}

/// What a menu offers for a port of `server`.
fn server_port_items(p: &crate::resources::LinePort, server: &ServerPorts) -> Vec<MenuItem<Pick>> {
    let port = p.listener.port;
    let pick = |pick| Pick::ServerPort(port, pick);
    let local = server.local(port);
    let here = local.map(|local| format!("localhost:{local}"));
    let mut items = Vec::new();
    if p.can_open() {
        items.push(item(format!("Open :{port}"), here, pick(PortPick::Open)));
        let detail = Some(format!(":{port}"));
        items.push(item("Copy URL", detail, pick(PortPick::CopyUrl)));
    } else if let Some(here) = here {
        let detail = Some(format!("{} :{port}", server.server));
        items.push(item(
            format!("Copy {here}"),
            detail,
            pick(PortPick::CopyHost),
        ));
    } else {
        items.push(item(
            format!("Forward :{port} to this machine"),
            Some("not a web page".into()),
            pick(PortPick::Forward),
        ));
    }
    if local.is_some() {
        items.push(stop_forwarding(port));
    }
    items
}

fn stop_forwarding(port: u16) -> MenuItem<Pick> {
    item(
        format!("Stop forwarding :{port}"),
        None,
        Pick::ServerPort(port, PortPick::Stop),
    )
}

/// What a link in a terminal's menu offers.
fn link_menu(uri: &str, remote: bool) -> Vec<MenuItem<Pick>> {
    if remote && crate::remote_ports::own_port(uri).is_some() {
        return vec![
            item("Open Link", None, Pick::OpenUrl(uri.to_owned())),
            item("Copy remote URL", None, Pick::Copy(uri.to_owned())),
        ];
    }
    if remote && !crate::shell::link_policy::opens_from_remote(uri) {
        let is_file = uri
            .get(..5)
            .is_some_and(|s| s.eq_ignore_ascii_case("file:"))
            || uri.starts_with('/');
        let label = if is_file {
            "Copy remote path"
        } else {
            "Copy remote URL"
        };
        let copy = uri.strip_prefix("file://").unwrap_or(uri).to_owned();
        return vec![item(label, None, Pick::Copy(copy))];
    }
    vec![
        item("Open Link", None, Pick::OpenUrl(uri.to_owned())),
        item("Copy Link", None, Pick::Copy(uri.to_owned())),
    ]
}

/// What a web link in a chat offers: Chasm's browser, beside `browser`'s
/// chat, only where it can show the page.
pub fn web_link_menu(url: &str, browser: Option<SessionId>) -> Vec<MenuItem<Pick>> {
    let beside = browser.map(|session| {
        let pick = Pick::OpenBeside(session, url.to_owned());
        item("Open in Chasm's browser", None, pick)
    });
    beside
        .into_iter()
        .chain([
            item(
                "Open in the system browser",
                None,
                Pick::OpenUrl(url.to_owned()),
            ),
            item("Copy link", None, Pick::Copy(url.to_owned())),
        ])
        .collect()
}

/// The menu of something in the status bar: one of the user's own items if
/// `own`, else one of Chasm's.
pub fn status_bar_menu(own: bool, can_act: bool) -> Vec<MenuItem<Pick>> {
    let act = |label: &str, pick| match can_act {
        true => item(label.to_owned(), None, Pick::StatusBar(pick)),
        false => disabled(label.to_owned(), None, Pick::StatusBar(pick)),
    };
    let mut items = Vec::new();
    if own {
        items.extend([
            item("Open program", None, Pick::StatusBar(StatusPick::Open)),
            act("Restart", StatusPick::Restart),
        ]);
    }
    items.extend([
        act("Turn off", StatusPick::TurnOff),
        separator(),
        item(
            "Status bar settings",
            None,
            Pick::StatusBar(StatusPick::Settings),
        ),
    ]);
    items
}

/// A terminal's menu: a link's items first when it opened on one, Copy
/// and adding to a chat while text is selected, the latter `addable` while
/// that chat takes it, sending to a chat `send` offers it to, and splitting
/// only for a terminal in a pane.
pub fn terminal_menu(
    link: Option<&str>,
    selection: Option<&AddTo>,
    addable: bool,
    send: Option<SendItem>,
    in_pane: bool,
    remote: bool,
) -> Vec<MenuItem<Pick>> {
    let term = |label: &str, pick| item(label.to_owned(), None, Pick::Terminal(pick));
    let mut items = link.map(|u| link_menu(u, remote)).unwrap_or_default();
    if !items.is_empty() {
        items.push(separator());
    }
    if let Some(to) = selection {
        items.push(term("Copy", TerminalPick::Copy));
        let add = term(&format!("Add to {}", to.name()), TerminalPick::AddToChat);
        items.push(add.enabled(addable));
        if let Some(send) = send {
            let label = format!("Send to {}", to.name());
            let pick = Pick::Terminal(TerminalPick::SendToChat);
            items.push(item(label, send.key, pick).enabled(send.enabled));
        }
    }
    items.extend([
        term(
            "Copy recent terminal context",
            TerminalPick::CopyRecentContext,
        ),
        term("Paste", TerminalPick::Paste),
        term("Select All", TerminalPick::SelectAll),
        term("Clear", TerminalPick::Clear),
        separator(),
        term("Find…", TerminalPick::Find),
    ]);
    if in_pane {
        use chasm_protocol::layout::Axis;
        items.extend([
            separator(),
            marked(
                term("Split Right", TerminalPick::Split(Axis::LeftRight)),
                Icon::SplitRight,
            ),
            marked(
                term("Split Down", TerminalPick::Split(Axis::TopBottom)),
                Icon::SplitDown,
            ),
        ]);
    }
    items.extend([
        separator(),
        marked(term("Close", TerminalPick::Close), Icon::X),
    ]);
    items
}

const OPEN_IN_EDITOR: &str = "Open in editor";

/// A changed or linked file's menu: copy its path from its worktree's
/// root, its whole path unless that is the path, and a changed file's
/// diff, open it in the editor and reveal it in the file manager. A file
/// gone from disk can only be copied. `editor_blocked` is why the editor
/// doesn't open a server's file, if it doesn't.
pub fn file_menu(
    file: &crate::file_actions::FileTarget,
    editor_blocked: Option<String>,
) -> Vec<MenuItem<Pick>> {
    let remote = !file.host.is_local();
    let gone = || Some("missing".to_owned());
    let there = |label: &str, how| {
        if remote {
            disabled(label.to_owned(), Some("remote".into()), Pick::OpenIn(how))
        } else if file.exists {
            item(label.to_owned(), None, Pick::OpenIn(how))
        } else {
            disabled(label.to_owned(), gone(), Pick::OpenIn(how))
        }
    };
    let copy_label = if remote {
        "Copy remote path"
    } else {
        "Copy path"
    };
    let mut items = Vec::new();
    if let Some(label) = file.whole {
        let key = crate::changes::WHOLE_KEY.to_owned();
        // The panel shows a server's files too.
        items.push(match file.exists || remote {
            true => item(label, Some(key), Pick::OpenWhole),
            false => disabled(label, gone(), Pick::OpenWhole),
        });
        items.push(separator());
    }
    items.push(item(copy_label, None, Pick::Copy(file.path.clone())));
    if !file.is_absolute() {
        items.push(item(
            if remote {
                "Copy absolute remote path"
            } else {
                "Copy absolute path"
            },
            None,
            Pick::Copy(file.absolute()),
        ));
    }
    if file.changed {
        items.push(match &file.diff {
            Some(diff) => item("Copy diff", None, Pick::CopyDiff(diff.clone())),
            None => disabled("Copy diff", None, Pick::CopyDiff(String::new())),
        });
    }
    items.extend([
        separator(),
        match editor_blocked {
            Some(why) => disabled(OPEN_IN_EDITOR, Some(why), Pick::OpenIn(OpenIn::Editor)),
            None if remote => item(OPEN_IN_EDITOR, None, Pick::OpenIn(OpenIn::Editor)),
            None => there(OPEN_IN_EDITOR, OpenIn::Editor),
        },
        there(crate::open_in::REVEAL, OpenIn::FileManager),
    ]);
    // The lookup finishes after the menu opens. Keep earlier items in order.
    if file.turn.is_some() {
        items.push(item("Open diff", None, Pick::OpenDiff));
    }
    if let Some(discards) = &file.discards {
        items.push(separator());
        items.push(discard("Discard changes", discards, Some(&file.path)));
    }
    items
}

fn discard(label: &str, of: &crate::changes::Discards, path: Option<&str>) -> MenuItem<Pick> {
    let pick = Pick::Discard(of.worktree.clone(), path.map(str::to_owned));
    match &of.blocked {
        Some(why) => disabled(label.to_owned(), Some(why.clone()), pick),
        None => item(label.to_owned(), None, pick),
    }
}

/// The menu of a row of the changes panel's timeline, or of a commit a chat
/// names, `github` being the web page of its repository.
pub fn commit_menu(of: &crate::changes::CommitMenu, github: Option<&str>) -> Vec<MenuItem<Pick>> {
    let click = chasm_editor::by_platform!("⌘ click", "Ctrl click");
    let mut items = vec![item(
        "Refer to in chat",
        of.row.then(|| click.to_owned()),
        Pick::Refer(of.reference.clone()),
    )];
    if let Some(discards) = &of.discards {
        items.push(discard("Discard all", discards, None));
    }
    let Some(commit) = &of.commit else {
        return items;
    };
    items.extend([
        separator(),
        item(
            "Copy hash",
            of.row.then(|| "Y".to_owned()),
            Pick::Copy(commit.hash.clone()),
        ),
        item(
            "Copy message",
            None,
            Pick::CopyMessage(commit.message.clone()),
        ),
    ]);
    if let Some((github, pushed)) = github.zip(commit.pushed) {
        let page = Pick::OpenUrl(format!(
            "{}/commit/{}",
            github.trim_end_matches('/'),
            commit.hash
        ));
        items.push(match pushed {
            true => item("Open on GitHub", None, page),
            false => disabled("Open on GitHub", Some("not pushed".to_owned()), page),
        });
    }
    items
}

/// The menu of a comment on a card of the changes panel.
pub fn comment_menu(of: &crate::changes::CommentMenu) -> Vec<MenuItem<Pick>> {
    let copy = chasm_editor::by_platform!("⌘C", "Ctrl+C");
    let selected = of.selected.clone();
    let only = Pick::SendOnly(of.only.clone());
    let mut items = vec![
        match of.only.blocked {
            None => item("Send only this", None, only),
            Some(why) => disabled("Send only this", Some(why.to_owned()), only),
        },
        separator(),
    ];
    items.extend(selected.map(|text| item("Copy", Some(copy.to_owned()), Pick::Copy(text))));
    items.push(item("Copy comment", None, Pick::Copy(of.text.clone())));
    if let Some(url) = &of.url {
        items.push(separator());
        items.push(item("Open on GitHub", None, Pick::OpenUrl(url.clone())));
    }
    items
}

/// An image's menu: copy the image file at `image`, then the menu of
/// `file` where the image is a file the chat names rather than one the
/// user sent.
pub fn image_menu(
    image: &std::path::Path,
    file: Option<&crate::file_actions::FileTarget>,
    editor_blocked: Option<String>,
) -> Vec<MenuItem<Pick>> {
    let mut items = vec![item("Copy Image", None, Pick::CopyImage(image.to_owned()))];
    if let Some(file) = file {
        items.push(separator());
        items.extend(file_menu(file, editor_blocked));
    }
    items
}

/// How a project's menu offers focus mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusItem {
    /// It is the focused project: show all of them again.
    Unfocus,
    /// Focus on it, which goes to it unless it is in view.
    Focus,
    /// Focus on it, but going to it waits for chasmd.
    Unavailable,
}

/// The project a project's menu is for.
#[derive(Clone, Copy, Debug)]
pub struct MenuProject<'a> {
    pub id: &'a ProjectId,
    pub name: &'a str,
    pub kind: ProjectKind,
    /// Its main worktree, or its folder.
    pub root: &'a str,
    pub muted: bool,
    /// Whether projects show icons, so that it offers to change its own.
    pub icons: bool,
    /// Whether something can open in it now.
    pub can_start: bool,
}

/// An item copying the link of the folder at `path`, which says why
/// there is none if no link can name it.
fn link_item(label: &'static str, path: &str) -> MenuItem<Pick> {
    match crate::links::folder(std::path::Path::new(path)) {
        Ok(link) => item(label, None, Pick::Copy(link)),
        Err(err) => disabled(label, Some(err.to_string()), Pick::Copy(String::new())),
    }
}

/// A project's menu: start an agent or a shell in its main worktree,
/// clean up and list its removed worktrees, focus on it or show every
/// project, move it to each profile of `moves` (ID and label), and close
/// it. A folder project's starts them in its folder, which it names, and
/// has no worktrees to clean up but offers git; Home says it never gets
/// git.
/// Context menu for a remote server's section header in the sidebar.
pub fn remote_host_menu(
    server_id: &crate::hosts::ServerId,
    name: &str,
    destination: &str,
    status: &crate::hosts::HostStatus,
    forwarded: &[chasm_client::tunnel::Forwarded],
    can_act: bool,
) -> Vec<MenuItem<Pick>> {
    use crate::hosts::HostStatus;
    let ready = can_act && status.is_ready();
    let offline_detail: Option<String> = if ready {
        None
    } else {
        Some(match status {
            HostStatus::ExplicitlyDisconnected => "Disconnected".to_owned(),
            HostStatus::Connecting | HostStatus::Synchronizing => "Connecting…".to_owned(),
            HostStatus::IdentityMismatch(_) => "Identity changed".to_owned(),
            HostStatus::InUse => "In use elsewhere".to_owned(),
            HostStatus::Incompatible(_) => "Update needed".to_owned(),
            HostStatus::CrashLoop { .. } => "Daemon error".to_owned(),
            HostStatus::Unavailable | HostStatus::Ready => "Offline".to_owned(),
        })
    };
    let entry = |label: String, pick: Pick| match ready {
        true => item(label, None, pick),
        false => disabled(label, offline_detail.clone(), pick),
    };
    let mut items = vec![
        heading(name.to_owned()),
        marked(
            entry(
                "Open project…".to_owned(),
                Pick::OpenRemoteProject(server_id.clone()),
            ),
            Icon::FolderPlus,
        ),
        marked(
            entry(
                format!("Copy project from {}…", crate::hosts::local_name_in_text()),
                Pick::CopyFromLocal(server_id.clone()),
            ),
            Icon::Laptop,
        ),
        separator(),
    ];
    if matches!(
        status,
        HostStatus::Ready | HostStatus::Connecting | HostStatus::Synchronizing
    ) {
        items.push(item(
            "Disconnect",
            Some("Agents keep working on the server".into()),
            Pick::DisconnectServer(server_id.clone()),
        ));
    } else {
        items.push(marked(
            item("Reconnect", None, Pick::ReconnectServer(server_id.clone())),
            Icon::Refresh,
        ));
    }
    items.push(marked(
        item(
            "Server settings…",
            None,
            Pick::ServerSettings(server_id.clone()),
        ),
        Icon::Sliders,
    ));
    if !forwarded.is_empty() {
        items.push(separator());
        // Here too, as a port's own menu goes when nothing listens on it.
        items.extend(forwarded.iter().map(|f| {
            let mut stop = stop_forwarding(f.remote);
            stop.detail = Some(format!("localhost:{}", f.local).into());
            stop
        }));
    }
    if !destination.is_empty() {
        items.push(separator());
        items.push(item(
            "Copy SSH destination",
            Some(destination.to_owned()),
            Pick::Copy(destination.to_owned()),
        ));
    }
    items
}

/// The sidebar's orders, `current` checked.
pub fn sort_menu(current: chasm_model::config::SidebarSort) -> Vec<MenuItem<Pick>> {
    use chasm_model::config::SidebarSort;
    vec![
        heading("Sort sidebar"),
        item("Manual order", None, Pick::Sort(SidebarSort::Manual))
            .checked(current == SidebarSort::Manual),
        item(
            "By activity",
            Some("latest first".into()),
            Pick::Sort(SidebarSort::Activity),
        )
        .checked(current == SidebarSort::Activity),
    ]
}

pub fn project_menu(
    project: MenuProject,
    closing: &super::close::Closing,
    can_act: bool,
    focus: FocusItem,
    moves: &[(String, String)],
) -> Vec<MenuItem<Pick>> {
    let entry = |label: &'static str, detail: Option<String>, pick: Pick| match can_act {
        true => item(label, detail, pick),
        false => disabled(label, detail, pick),
    };
    // What opens something needs only the lists, whatever chat loads.
    let start = |label: &'static str, detail: Option<String>, pick: Pick| match project.can_start {
        true => item(label, detail, pick),
        false => disabled(label, detail, pick),
    };
    let MenuProject { id, name, .. } = project;
    let close = Pick::CloseProject(id.clone());
    let at = project
        .kind
        .is_folder()
        .then(|| crate::paths::tilde(project.root));
    let worktrees = match project.kind {
        ProjectKind::Git => vec![
            start("Open branch or PR…", None, Pick::OpenBranch(id.clone())),
            start("Set up worktrees…", None, Pick::SetUpWorktrees(id.clone())),
            // The sheets fetch their lists themselves and say when they
            // can't.
            item("Clean up worktrees…", None, Pick::CleanUp(id.clone())),
            item("Recently removed…", None, Pick::RecentlyRemoved(id.clone())),
        ],
        // Home never becomes a git project, so it has nothing here.
        ProjectKind::Home => Vec::new(),
        ProjectKind::Folder => vec![
            separator(),
            entry(
                "Set up git…",
                Some("git init and an empty first commit".into()),
                Pick::SetUpGit(id.clone()),
            ),
        ],
    };
    // chasmd says why it can't move, if it can't.
    let mut move_items = Vec::new();
    for (profile, label) in moves {
        if move_items.is_empty() {
            move_items.push(separator());
        }
        let pick = Pick::MoveProject(id.clone(), profile.clone());
        let label = format!("Move to {label}");
        move_items.push(match can_act {
            true => item(label, None, pick),
            false => disabled(label, Some("chasmd isn't available".into()), pick),
        });
    }
    let mut items = vec![
        heading(name.to_owned()),
        marked(
            start("New agent", at.clone(), Pick::NewAgent(id.clone())),
            Icon::Agent,
        ),
        marked(
            start("New shell", at, Pick::NewShell(id.clone())),
            Icon::Terminal,
        ),
    ];
    items.extend(worktrees);
    items.extend([
        separator(),
        match focus {
            FocusItem::Unfocus => item("Show all projects", None, Pick::Focus(None)),
            FocusItem::Focus => item("Focus on this project", None, Pick::Focus(Some(id.clone()))),
            FocusItem::Unavailable => disabled(
                "Focus on this project",
                Some("chasmd isn't available".into()),
                Pick::Focus(Some(id.clone())),
            ),
        },
    ]);
    // Home is each profile's own, which a link to its folder isn't.
    let offline = (!can_act).then(|| "chasmd isn't available".into());
    if project.kind != ProjectKind::Home {
        items.push(entry(
            "Rename",
            offline.clone(),
            Pick::RenameProject(id.clone()),
        ));
    }
    if project.icons {
        items.push(entry(
            "Change icon…",
            offline.clone(),
            Pick::ChangeIcon(id.clone()),
        ));
    }
    let mute = match project.muted {
        true => "Unmute notifications",
        false => "Mute notifications",
    };
    items.push(entry(
        mute,
        offline,
        Pick::MuteProject(id.clone(), !project.muted),
    ));
    if project.kind != ProjectKind::Home {
        items.push(link_item("Copy project link", project.root));
    }
    items.extend([
        separator(),
        marked(
            match (can_act, closing.summary()) {
                (false, _) => disabled(
                    "Close project",
                    Some("chasmd isn't available".into()),
                    close,
                ),
                (true, None) => disabled("Close project", Some("nothing to close".into()), close),
                (true, Some(what)) => item("Close project", Some(what), close),
            },
            Icon::X,
        ),
    ]);
    // Before the close, below its separator.
    items.splice(items.len() - 2..items.len() - 2, move_items);
    items
}

/// What the levels are of.
const NEW_ON_GITHUB: &str = "New on GitHub";

/// What a level is called, and what it counts.
pub fn github_level_label(level: GithubLevel) -> (&'static str, &'static str) {
    match level {
        GithubLevel::Everything => ("Everything", "Every new issue and PR"),
        GithubLevel::ForMe => ("For me", "Reviews, assignments and mentions"),
        GithubLevel::Off => ("Off", "Don't check this project"),
    }
}

/// Which of project `id`'s issues and pull requests count as new, its own
/// choice checked.
pub fn github_levels(id: &ProjectId, github: &ProjectGithub, can_act: bool) -> Vec<MenuItem<Pick>> {
    let choice = |label: &'static str, detail: Option<&str>, level| {
        let pick = Pick::GithubLevel(id.clone(), level);
        let detail = detail.map(str::to_owned);
        let entry = match can_act {
            true => item(label, detail, pick),
            false => disabled(label, detail, pick),
        };
        entry.checked(github.choice == level)
    };
    let own = |level| {
        let (label, detail) = github_level_label(level);
        choice(label, Some(detail), Some(level))
    };
    // Under a choice of the project's own, the level in force is that one.
    let default = (github.level)
        .filter(|_| github.choice.is_none())
        .map(|level| github_level_label(level).0);
    vec![
        heading(NEW_ON_GITHUB),
        choice("Use default", default, None),
        own(GithubLevel::Everything),
        own(GithubLevel::ForMe),
        own(GithubLevel::Off),
    ]
}

/// The [`github_levels`] as the project's menu leads to them: under the way
/// back, which names them.
pub fn project_github_levels(
    id: &ProjectId,
    github: &ProjectGithub,
    can_act: bool,
) -> Vec<MenuItem<Pick>> {
    let from = Box::new(Pick::GithubLevels(id.clone()));
    let back = item(NEW_ON_GITHUB, None, Pick::BackToProject(id.clone(), from));
    let mut items = github_levels(id, github, can_act);
    items.splice(
        ..1,
        [
            marked(back, Icon::ChevronLeft).leads(Leads::Back),
            separator(),
        ],
    );
    items
}

/// What an action on an issue or pull request is called, with an ellipsis
/// when it leaves the prompt for the user to send.
pub fn github_action_label(action: &GithubAction) -> String {
    match action.send {
        true => action.name.clone(),
        false => format!("{}…", action.name),
    }
}

/// What a listed issue or pull request offers, `worktree` being the one it
/// is in and that one's name, if it is in one.
pub fn github_item_menu(
    item: &GithubItem,
    worktree: Option<(WorktreeRef, &str)>,
    actions: Vec<GithubAction>,
    can_act: bool,
) -> Vec<MenuItem<Pick>> {
    let number = item.number;
    let act =
        |label: String, pick, glyph| marked(MenuItem::action(label, pick).enabled(can_act), glyph);
    let mut items = vec![marked(
        MenuItem::action("Open on GitHub", Pick::OpenGithubItem(number)),
        Icon::ArrowUpRight,
    )];
    items.extend(worktree.map(|(at, name)| {
        marked(
            MenuItem::action(format!("Go to {name}"), Pick::GoToWorktree(at)),
            Icon::Branch,
        )
    }));
    items.push(separator());
    items.extend(actions.into_iter().map(|action| {
        let label = github_action_label(&action);
        act(
            label,
            Pick::StartOnGithubItem(number, Box::new(action)),
            Icon::Agent,
        )
    }));
    if item.new {
        items.push(separator());
        items.push(act(
            "Mark as seen".into(),
            Pick::SeeGithubItem(number),
            Icon::Check,
        ));
    }
    items
}

/// Adds the row that leads to the [`project_github_levels`], naming the
/// level in force, to a project's menu if it has a repository on GitHub. It
/// goes with the project's other settings, below its name and icon.
pub fn with_github(
    mut items: Vec<MenuItem<Pick>>,
    id: &ProjectId,
    github: Option<&ProjectGithub>,
    can_act: bool,
) -> Vec<MenuItem<Pick>> {
    if let Some(github) = github {
        let above = |i: &MenuItem<Pick>| {
            matches!(
                i.action,
                Some(Pick::Focus(_) | Pick::RenameProject(_) | Pick::ChangeIcon(_))
            )
        };
        let at = items
            .iter()
            .rposition(above)
            .map_or(items.len(), |ix| ix + 1);
        let pick = Pick::GithubLevels(id.clone());
        let level = github.level.or(github.choice);
        let row = match can_act {
            true => {
                let level = level.map(|l| github_level_label(l).0.to_owned());
                item(NEW_ON_GITHUB, level, pick)
            }
            false => disabled(NEW_ON_GITHUB, Some("chasmd isn't available".into()), pick),
        };
        items.insert(at, row.leads(Leads::In));
    }
    items
}

/// Adds to a project's menu what acts on its place in the sidebar: a move
/// up or down before the close. A project with no live work (`empty`) has
/// nothing to stop, so its close takes it out of the sidebar.
pub fn with_listing(
    mut items: Vec<MenuItem<Pick>>,
    id: &ProjectId,
    empty: bool,
    (first, last): (bool, bool),
) -> Vec<MenuItem<Pick>> {
    let step = |label: &'static str, down: bool, end: bool| {
        let pick = Pick::StepProject(id.clone(), down);
        match end {
            true => disabled(label, None, pick),
            false => item(label, None, pick),
        }
    };
    let at = items.len().saturating_sub(1);
    items.splice(
        at..at,
        [
            step("Move up", false, first),
            step("Move down", true, last),
            separator(),
        ],
    );
    // With nothing live to close, closing is only the removal.
    if empty && let Some(close) = items.last_mut() {
        *close = marked(
            item("Close project", None, Pick::RemoveFromSidebar(id.clone())),
            Icon::X,
        );
    }
    items
}

/// What a snoozed session's time stands for: when it wakes, the day
/// too unless that is today, and the date past the coming week.
pub fn snoozed_until<Tz: TimeZone>(until: &SnoozeUntil, now: &DateTime<Tz>) -> String {
    let at_ms = match until {
        SnoozeUntil::UntilNeeded {} => return "Snoozed until it needs you".to_owned(),
        SnoozeUntil::UntilWoken {} => return "Snoozed until you wake it".to_owned(),
        SnoozeUntil::Deadline { at_ms } => *at_ms,
    };
    if at_ms <= now.timestamp_millis() {
        return "Waking now".to_owned();
    }
    let Some(at) = now.timezone().timestamp_millis_opt(at_ms).single() else {
        return "Snoozed".to_owned();
    };
    let days = (at.date_naive() - now.date_naive()).num_days();
    if let Some(date) = far_date(at_ms, now) {
        return format!("Snoozed until {date} {}", at.naive_local().format("%-H:%M"));
    }
    let format = match days {
        0 => "%-H:%M",
        _ => "%a %-H:%M",
    };
    format!("Snoozed until {}", at.naive_local().format(format))
}

/// The date of a time past the coming week, with its year once the date
/// alone could be the coming one.
pub fn far_date<Tz: TimeZone>(at_ms: i64, now: &DateTime<Tz>) -> Option<String> {
    let at = now.timezone().timestamp_millis_opt(at_ms).single()?;
    let format = match (at.date_naive() - now.date_naive()).num_days() {
        ..7 => return None,
        7..365 => "%b %-d",
        _ => "%b %-d, %Y",
    };
    Some(at.naive_local().format(format).to_string())
}

/// `target`'s menu over everything at `at`, in window coordinates, the
/// `key`th opened, on the item that does `start` if there is one. The
/// archived sessions' menu shows what `query` found, and a snooze's field the
/// time it means; they tell `on_query` of each change to it.
pub fn overlay(
    (key, start): (usize, Option<&Pick>),
    target: &MenuTarget,
    items: Vec<MenuItem<Pick>>,
    at: Point<Pixels>,
    (query, on_query): (&str, impl Fn(String, &mut App) + 'static),
    on_pick: impl Fn(Pick, &mut Window, &mut App) + 'static,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let start = start.and_then(|pick| items.iter().position(|i| i.action.as_ref() == Some(pick)));
    let owner = match target {
        // The control that opened the menu it is a level of.
        MenuTarget::SnoozeTime(from) => from,
        target => target,
    };
    let panel = menu_panel(&items, on_pick, on_dismiss)
        .owner(owner)
        .start(start);
    let panel = match target {
        MenuTarget::Base(_) => panel.filterable("Filter branches"),
        MenuTarget::Archived => panel.searching("Filter archived sessions", query, on_query),
        MenuTarget::SnoozeTime(_) => panel.asking(
            "30m, 14:00, thu 14, 5 jan 10:00",
            Icon::Alarm.path(),
            query,
            on_query,
        ),
        MenuTarget::Emoji(_) => panel.filterable("Filter emoji"),
        _ => panel,
    };
    anchored_menu(panel)
        // Each opening starts with a fresh selection and focus.
        .id(("focus-menu", key))
        // A pixel past the pointer, which stays on what it pressed:
        // pressed there again, that closes the menu.
        .position(at + gpui::point(gpui::px(1.), gpui::px(1.)))
        .into_any_element()
}

/// The bar that undoes the last snooze or archive, at the foot of the
/// sidebar's list.
pub fn toast(
    offer: &UndoOffer,
    on_undo: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_dismiss: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let enabled = !offer.undoing;
    let undo = crate::toast::action("undo-focus", Some(Icon::Undo), "Undo".into(), enabled)
        .when(enabled, |b| b.on_click(on_undo));
    let note = offer.stopped().map(SharedString::from);
    crate::toast::card_with_note("undo-toast", offer.text().into(), note)
        .mx(style::r(8.))
        .mb(style::r(8.))
        .child(undo)
        .child(crate::toast::close("dismiss-undo").on_click(on_dismiss))
        .into_any_element()
}

#[cfg(test)]
pub(crate) mod tests {
    use chasm_protocol::AttentionReason;
    use chasm_protocol::Disposition;
    use chrono::{FixedOffset, TimeZone};

    use super::*;

    pub(crate) fn row(status: SessionStatus) -> AgentRow {
        AgentRow {
            id: "01JEB6Q8Z3M4N5P6Q7R8S9T001".parse().unwrap(),
            harness: chasm_model::Harness::Claude,
            approvals: Default::default(),
            title: "agent".into(),
            titled: true,
            cwd: "/a".into(),
            profile: String::new(),
            elsewhere: None,
            status,
            clock: None,
            open_request: None,
            open_request_ids: Vec::new(),
            unseen: false,
            completed: false,
            last_turn_failed: false,
            needs_you: false,
            effective: None,
            usage_limit: None,
            disposition: None,
            stop: None,
            draft: false,
            queued: 0,
            underway: false,
            armed: None,
            unprompted: false,
            setup: None,
            background: None,
            project: None,
            worktree: None,
            created_ms: 0,
            changed_ms: None,
            last_activity_ms: 0,
            role: Default::default(),
            run_of: None,
            parent: None,
            model: None,
            subagents: Vec::new(),
        }
    }

    #[test]
    fn a_project_s_menu_offers_levels_only_with_a_github_remote() {
        let id = ProjectId("p".into());
        let github = |choice| ProjectGithub {
            url: "https://github.com/acme/app".into(),
            choice,
            level: Some(GithubLevel::ForMe),
            new_issues: 0,
            new_prs: 0,
            open_issues: 0,
            open_prs: 0,
        };
        let closing = super::super::close::Closing::default();
        let base = |can_act| project_menu(acme(&id), &closing, can_act, FocusItem::Focus, &[]);
        let plain = shown(&base(true));
        assert_eq!(shown(&with_github(base(true), &id, None, true)), plain);
        // One row, with the project's other settings, names the level in
        // force.
        let row = |github: &ProjectGithub, can_act| {
            let items = with_github(base(can_act), &id, Some(github), can_act);
            assert_eq!(items.len(), base(can_act).len() + 1);
            let at = (items.iter())
                .position(|i| i.action == Some(Pick::GithubLevels(id.clone())))
                .unwrap();
            assert_eq!(items[at - 1].label, "Change icon…");
            assert_eq!(items[at + 1].label, "Mute notifications");
            assert_eq!(items[at].leads, Some(Leads::In));
            shown(&items[at..=at]).remove(0)
        };
        assert_eq!(row(&github(None), true), "New on GitHub (For me)");
        let unknown = ProjectGithub {
            level: None,
            ..github(None)
        };
        assert_eq!(row(&unknown, true), "New on GitHub");
        assert_eq!(
            row(&github(None), false),
            "-New on GitHub (chasmd isn't available)"
        );

        // The tick is on the project's own choice, not the level in force.
        for (choice, ticked) in [
            (None, "Use default"),
            (Some(GithubLevel::Everything), "Everything"),
            (Some(GithubLevel::ForMe), "For me"),
            (Some(GithubLevel::Off), "Off"),
        ] {
            let items = project_github_levels(&id, &github(choice), true);
            let checked: Vec<_> = (items.iter())
                .filter(|i| i.checked)
                .map(|i| (i.label.to_string(), i.action.clone()))
                .collect();
            let pick = Pick::GithubLevel(id.clone(), choice);
            assert_eq!(checked, [(ticked.to_owned(), Some(pick))]);
            assert_eq!(items[0].leads, Some(Leads::Back));
        }
        // What the default gives shows where it is known.
        for (choice, level, shown) in [
            (None, Some(GithubLevel::ForMe), Some("For me")),
            (None, None, None),
            (Some(GithubLevel::Off), Some(GithubLevel::Off), None),
        ] {
            let github = ProjectGithub {
                level,
                ..github(choice)
            };
            let items = github_levels(&id, &github, true);
            assert_eq!(items[1].label, "Use default");
            assert_eq!(items[1].detail.as_ref().map(|d| d.as_ref()), shown);
        }
        let away = project_github_levels(&id, &github(None), false);
        let levels = |i: &&MenuItem<Pick>| matches!(i.action, Some(Pick::GithubLevel(..)));
        assert_eq!(away.iter().filter(levels).count(), 4);
        assert!(!away.iter().filter(levels).any(|i| i.enabled));
    }

    #[test]
    fn an_image_menu_copies_the_image_before_its_file_s_items() {
        let labels = |items: &[MenuItem<Pick>]| -> Vec<String> {
            (items.iter())
                .filter(|i| i.action.is_some())
                .map(|i| i.label.to_string())
                .collect()
        };
        let sent = image_menu(std::path::Path::new("/store/ab"), None, None);
        assert_eq!(labels(&sent), ["Copy Image"]);
        assert_eq!(sent[0].action, Some(Pick::CopyImage("/store/ab".into())));
        let file = crate::file_actions::FileTarget::linked(
            Some("/w"),
            std::path::Path::new("/w/shot.png"),
            None,
        );
        let named = image_menu(std::path::Path::new("/w/shot.png"), Some(&file), None);
        assert_eq!(
            labels(&named),
            [
                "Copy Image",
                "Copy path",
                "Copy absolute path",
                "Open in editor",
                crate::open_in::REVEAL,
            ]
        );
    }

    #[test]
    fn a_changed_files_menu_copies_and_opens_what_is_there() {
        let shown = |items: &[MenuItem<Pick>]| -> Vec<(String, bool)> {
            (items.iter())
                .filter(|i| i.action.is_some())
                .map(|i| (i.label.to_string(), i.enabled))
                .collect()
        };
        let file = crate::file_actions::FileTarget {
            host: crate::hosts::HostId::Local,
            root: "/w".into(),
            path: "src/a.rs".into(),
            diff: Some("--- a/src/a.rs\n".into()),
            changed: true,
            turn: None,
            line: None,
            exists: true,
            discards: None,
            whole: None,
        };
        let items = file_menu(&file, None);
        assert_eq!(items[0].action, Some(Pick::Copy("src/a.rs".into())));
        assert_eq!(items[1].action, Some(Pick::Copy("/w/src/a.rs".into())));
        assert_eq!(
            items[2].action,
            Some(Pick::CopyDiff("--- a/src/a.rs\n".into()))
        );
        assert!(shown(&items).iter().all(|(_, enabled)| *enabled));
        // Gone, or its diff not read yet, it still copies its paths.
        let gone = crate::file_actions::FileTarget {
            diff: None,
            exists: false,
            discards: None,
            ..file
        };
        assert_eq!(
            shown(&file_menu(&gone, None)),
            [
                ("Copy path".into(), true),
                ("Copy absolute path".into(), true),
                ("Copy diff".into(), false),
                ("Open in editor".into(), false),
                (crate::open_in::REVEAL.into(), false),
            ]
        );
    }

    #[test]
    fn a_file_listed_in_the_changes_opens_whole_from_the_top_of_its_menu() {
        let mut file = crate::file_actions::FileTarget {
            exists: true,
            whole: Some("Show rendered"),
            ..crate::file_actions::FileTarget::at("/w", "/w", "a.md", None)
        };
        let first = |file: &_| {
            let first = file_menu(file, None).remove(0);
            let detail = first.detail.map(|d| d.to_string());
            (first.label.to_string(), detail, first.action, first.enabled)
        };
        let label = || "Show rendered".to_owned();
        assert_eq!(
            first(&file),
            (label(), Some("O".into()), Some(Pick::OpenWhole), true)
        );
        file.exists = false;
        assert_eq!(
            first(&file),
            (
                label(),
                Some("missing".into()),
                Some(Pick::OpenWhole),
                false
            )
        );
    }

    #[test]
    fn a_linked_files_menu_offers_only_a_verified_turn_and_copies_a_whole_path_once() {
        let labels = |file| -> Vec<String> {
            (file_menu(&file, None).iter())
                .filter(|i| i.action.is_some())
                .map(|i| i.label.to_string())
                .collect()
        };
        let linked = |path: &str| {
            crate::file_actions::FileTarget::linked(Some("/w"), std::path::Path::new(path), None)
        };
        assert_eq!(
            labels(linked("/w/history/plan.md")),
            [
                "Copy path",
                "Copy absolute path",
                "Open in editor",
                crate::open_in::REVEAL
            ]
        );
        assert_eq!(
            labels(linked("/home/me/notes.md")),
            ["Copy path", "Open in editor", crate::open_in::REVEAL]
        );
        let mut file = linked("/w/src/lib.rs");
        let original = labels(file.clone());
        file.turn = Some((
            format!("{:026}", 1).parse().unwrap(),
            format!("{:026}", 2).parse().unwrap(),
        ));
        assert_eq!(
            file_menu(&file, None).last().unwrap().action,
            Some(Pick::OpenDiff)
        );
        assert_eq!(labels(file), [original, vec!["Open diff".into()]].concat());
    }

    pub(crate) fn ctx() -> MenuCtx {
        MenuCtx {
            can_act: true,
            pending: false,
            sending: false,
            archiving: false,
        }
    }

    /// A Thursday afternoon.
    fn now() -> DateTime<FixedOffset> {
        FixedOffset::east_opt(2 * 3600)
            .unwrap()
            .with_ymd_and_hms(2026, 12, 3, 14, 30, 0)
            .unwrap()
    }

    /// A worktree menu's facts for a worktree agents can start in.
    fn linked<'a>(
        kind: WorktreeKind,
        branch: Option<&'a str>,
        base: Option<&'a str>,
    ) -> WorktreeMenu<'a> {
        WorktreeMenu {
            kind,
            branch,
            base,
            can_start: true,
            busy: None,
            merge_busy: None,
            upstream: None,
            pr: None,
            remote: false,
            editor_blocked: None,
        }
    }

    /// Each pickable item's label and detail; disabled ones with `-`.
    pub(crate) fn shown(items: &[MenuItem<Pick>]) -> Vec<String> {
        items
            .iter()
            .filter(|i| i.action.is_some())
            .map(|i| {
                let detail = i
                    .detail
                    .as_ref()
                    .map_or(String::new(), |d| format!(" ({d})"));
                let mark = if i.enabled { "" } else { "-" };
                format!("{mark}{}{detail}", i.label)
            })
            .collect()
    }

    #[test]
    fn a_main_checkout_s_menu_updates_it_from_its_remote_branch() {
        let worktree = WorktreeRef {
            project: chasm_protocol::ProjectId("p".into()),
            path: "/w".into(),
        };
        let updates = |behind, merge_busy| {
            let upstream = chasm_protocol::UpstreamRow {
                name: "origin/main".into(),
                behind,
                ahead: 0,
                failed: behind.is_none(),
                checked_ms: None,
            };
            let menu = WorktreeMenu {
                upstream: Some(&upstream),
                merge_busy,
                ..linked(WorktreeKind::Main, Some("main"), None)
            };
            (shown(&worktree_menu(&worktree, menu)).into_iter())
                .find(|l| l.contains("Update from"))
                .unwrap()
        };
        assert_eq!(updates(Some(3), None), "Update from origin/main (3 behind)");
        assert_eq!(updates(Some(0), None), "Update from origin/main");
        assert_eq!(updates(None, None), "Update from origin/main");
        assert_eq!(
            updates(Some(3), Some("being updated")),
            "-Update from origin/main (being updated)"
        );
        let menu = linked(WorktreeKind::Main, Some("main"), None);
        let none = shown(&worktree_menu(&worktree, menu));
        assert!(!none.iter().any(|l| l.contains("Update from")), "{none:?}");
    }

    #[test]
    fn a_job_s_menu_opens_web_pages_and_copies_other_ports() {
        let mut job: chasm_protocol::Job = serde_json::from_value(serde_json::json!({
            "owner": {"Stray": {}}, "role": {"Command": {}}, "pid": 7, "start_us": 1,
            "pgid": 7, "command": "node server.js", "footprint": 0, "procs": [],
            "cpu": null, "cpu5": null, "growing": false, "runaway": null, "dismissed": false,
            "worktree": null, "run": null,
        }))
        .unwrap();
        let labels = |job: &chasm_protocol::Job| {
            process_menu(&[], job, None, None, true, 0)
                .iter()
                .map(|i| i.label.to_string())
                .collect::<Vec<_>>()
        };
        assert!(!labels(&job).iter().any(|l| l.contains("localhost")));
        let port = |port, web| chasm_protocol::Port {
            port,
            web,
            named_url: None,
        };
        job.ports = vec![
            port(5173, Some(true)),
            port(9229, Some(false)),
            port(8000, None),
        ];
        let items = process_menu(&[], &job, None, None, true, 0);
        let picks: Vec<_> = items.iter().filter_map(|i| i.action.clone()).collect();
        let labels = labels(&job);
        let at = |l: &str| labels.iter().position(|x| x == l).unwrap();
        assert_eq!(
            items[at("Open localhost:5173")].action,
            Some(Pick::OpenUrl("http://localhost:5173".into()))
        );
        assert_eq!(
            items[at("Copy localhost:9229")].action,
            Some(Pick::Copy("localhost:9229".into()))
        );
        // Not probed yet: both.
        assert!(labels.contains(&"Open localhost:8000".to_owned()));
        assert!(picks.contains(&Pick::Copy("http://localhost:8000".into())));

        let origin = "http://feature-x.demo.localhost:40000";
        job.ports.truncate(1);
        job.ports[0].named_url = Some(origin.into());
        let actions = port_items(
            &crate::resources::line_ports(&job, &Default::default()).collect::<Vec<_>>(),
            None,
        )
        .into_iter()
        .filter_map(|i| i.action)
        .collect::<Vec<_>>();
        let mut other = job.clone();
        other.pid += 1;
        other.ports = vec![port(5173, Some(true)), port(8000, None)];
        let raw = "http://localhost:5173";
        let mut outside = other.clone();
        outside.worktree = Some(WorktreeRef {
            project: chasm_protocol::ProjectId("demo".into()),
            path: "/other".into(),
        });
        let all = [job.clone(), outside];
        let menu = process_menu(&all, &job, None, None, true, 0);
        let urls: Vec<_> = menu
            .into_iter()
            .filter_map(|i| match i.action? {
                Pick::OpenUrl(url) | Pick::Copy(url) => Some(url),
                _ => None,
            })
            .collect();
        assert_eq!(urls, [origin, origin]);
        let mut unnamed = job.clone();
        unnamed.ports[0].named_url = None;
        assert_eq!(jobs_menu(&all, &[&unnamed], None, None).len(), 1);
        let combined = jobs_menu(&[other.clone(), job.clone()], &[&other, &job], None, None);
        assert_eq!(
            combined
                .iter()
                .filter(|i| i.action == Some(Pick::OpenUrl(raw.into())))
                .count(),
            1
        );
        assert_eq!(
            actions,
            [
                Pick::OpenUrl(origin.into()),
                Pick::Copy(origin.into()),
                Pick::OpenUrl(raw.into()),
                Pick::Copy(raw.into()),
            ]
        );
    }

    #[test]
    fn a_job_s_menu_ends_with_its_stop_but_a_runtime_s_doesn_t() {
        let job = |role: serde_json::Value, procs: usize| -> chasm_protocol::Job {
            let proc = serde_json::json!({"pid": 7, "name": "node", "footprint": 0});
            serde_json::from_value(serde_json::json!({
                "owner": {"Stray": {}}, "role": role, "pid": 7, "start_us": 1,
                "pgid": 48119, "command": "pnpm dev", "footprint": 0,
                "procs": vec![proc; procs], "cpu": null, "cpu5": null, "growing": false,
                "runaway": null, "dismissed": false, "worktree": null, "run": null,
            }))
            .unwrap()
        };
        let one = process_menu(
            &[],
            &job(serde_json::json!({"Command": {}}), 1),
            None,
            None,
            true,
            0,
        );
        let last = one.last().unwrap();
        assert_eq!(shown(&one).last().unwrap(), "Stop process (pid 7)");
        assert!(last.danger && last.enabled);
        assert_eq!(
            last.action,
            Some(Pick::StopJob {
                pid: 7,
                start_us: 1,
                command: "pnpm dev".into()
            })
        );
        let group = process_menu(
            &[],
            &job(serde_json::json!({"Command": {}}), 3),
            None,
            None,
            false,
            0,
        );
        assert_eq!(
            shown(&group).last().unwrap(),
            "-Stop 3 processes (chasmd isn't available)"
        );
        let runtime = process_menu(
            &[],
            &job(serde_json::json!({"Runtime": {}}), 1),
            None,
            None,
            true,
            0,
        );
        assert!(!runtime.iter().any(|i| i.label.starts_with("Stop")));
    }

    #[test]
    fn lists_the_agents_waiting_to_open_one() {
        let waiting = |title: &str, n: u8, reason: AttentionReason| AgentRow {
            id: format!("01JEB6Q8Z3M4N5P6Q7R8S9T00{n}").parse().unwrap(),
            title: title.into(),
            titled: true,
            effective: Some(chasm_protocol::EffectiveAttention {
                rank: reason.rank(),
                reason,
                cause_id: format!("c{n}"),
                cause_ms: 0,
            }),
            cwd: format!("/src/acme-{n}"),
            ..row(SessionStatus::Blocked {})
        };
        let rows = [
            waiting("a", 1, AttentionReason::Question {}),
            waiting(
                "a",
                2,
                AttentionReason::Approval {
                    tool: "Bash".into(),
                },
            ),
            waiting(
                "b",
                3,
                AttentionReason::TurnFailed {
                    message: "x".into(),
                },
            ),
        ];
        let refs: Vec<_> = rows.iter().collect();
        // Each row: what it waits on under its title, and since when.
        let items = needs_menu("acme", &refs, 3 * 3_600_000);
        assert_eq!(
            shown(&items),
            ["a · acme-1 (3h)", "a · acme-2 (3h)", "b (3h)"]
        );
        let subtitles: Vec<_> = items[1..]
            .iter()
            .map(|i| i.subtitle.as_ref().map(ToString::to_string))
            .collect();
        assert_eq!(
            subtitles,
            [
                Some("Asks a question".into()),
                Some("Run Bash?".into()),
                Some("x".into())
            ]
        );
        assert_eq!(items[2].icon_color, Some(style::wait().into()));
        assert_eq!(items[3].action, Some(Pick::Show(rows[2].id)));

        // In focus mode, those of the other projects under a heading each.
        let waiting = [
            super::super::focus::Waiting {
                name: "zeta",
                agents: vec![&rows[0], &rows[1]],
            },
            super::super::focus::Waiting {
                name: "omega",
                agents: vec![&rows[2]],
            },
        ];
        let items = elsewhere_menu(&waiting, 3 * 3_600_000);
        let outline: Vec<String> = (items.iter())
            .map(|i| match (&i.action, i.heading) {
                (_, true) => format!("# {}", i.label),
                (None, _) => "--".into(),
                (Some(_), _) => i.label.to_string(),
            })
            .collect();
        assert_eq!(
            outline,
            ["# zeta", "a · acme-1", "a · acme-2", "--", "# omega", "b"]
        );
        assert_eq!(items[5].action, Some(Pick::Show(rows[2].id)));
    }

    fn acme(id: &ProjectId) -> MenuProject<'_> {
        MenuProject {
            id,
            name: "acme",
            kind: ProjectKind::Git,
            root: "/src/acme",
            muted: false,
            icons: true,
            can_start: true,
        }
    }

    #[test]
    fn a_folder_project_s_menu_starts_things_in_its_folder_and_has_no_worktrees() {
        let id = ProjectId("p".into());
        let closing = super::super::close::Closing::default();
        let home = crate::paths::home_dir().unwrap();
        let notes = home.join("notes");
        let menu = |kind, root: &str| {
            let project = MenuProject {
                id: &id,
                name: "notes",
                kind,
                root,
                muted: false,
                icons: true,
                can_start: true,
            };
            shown(&project_menu(
                project,
                &closing,
                true,
                FocusItem::Focus,
                &[],
            ))
        };
        assert_eq!(
            menu(ProjectKind::Folder, notes.to_str().unwrap()),
            [
                if cfg!(windows) {
                    r"New agent (~\notes)"
                } else {
                    "New agent (~/notes)"
                },
                if cfg!(windows) {
                    r"New shell (~\notes)"
                } else {
                    "New shell (~/notes)"
                },
                "Set up git… (git init and an empty first commit)",
                "Focus on this project",
                "Rename",
                "Change icon…",
                "Mute notifications",
                "Copy project link",
                "-Close project (nothing to close)",
            ]
        );
        assert_eq!(
            menu(ProjectKind::Home, home.to_str().unwrap()),
            [
                "New agent (~)",
                "New shell (~)",
                "Focus on this project",
                "Change icon…",
                "Mute notifications",
                "-Close project (nothing to close)",
            ]
        );
        let folder = WorktreeRef {
            project: id.clone(),
            path: notes.to_string_lossy().into_owned(),
        };
        assert_eq!(
            shown(&worktree_menu(
                &folder,
                linked(WorktreeKind::Folder, None, None)
            )),
            [
                "New agent",
                "New shell",
                "Open in editor",
                crate::open_in::REVEAL,
                "Copy path",
                "Processes…"
            ]
        );
    }

    #[test]
    fn a_project_moves_to_each_other_profile_before_its_close() {
        let id = ProjectId("p".into());
        let closing = super::super::close::Closing::default();
        let moves = [("work".to_owned(), "Work".to_owned())];
        let items = project_menu(acme(&id), &closing, true, FocusItem::Focus, &moves);
        let labels: Vec<_> = items.iter().map(|i| i.label.to_string()).collect();
        assert_eq!(
            labels[labels.len() - 4..],
            ["", "Move to Work", "", "Close project"]
        );
        let moving = items.iter().find(|i| i.label.as_ref() == "Move to Work");
        assert_eq!(
            moving.and_then(|i| i.action.clone()),
            Some(Pick::MoveProject(id.clone(), "work".into()))
        );
        let offline = project_menu(acme(&id), &closing, false, FocusItem::Focus, &moves);
        assert!(
            offline
                .iter()
                .any(|i| i.label.as_ref() == "Move to Work" && !i.enabled)
        );
    }

    #[test]
    fn recently_removed_is_on_the_project_not_its_worktrees() {
        let id = ProjectId("p".into());
        let closing = super::super::close::Closing::default();
        let project = |can_act| project_menu(acme(&id), &closing, can_act, FocusItem::Focus, &[]);
        assert_eq!(
            shown(&project(true)),
            [
                "New agent",
                "New shell",
                "Open branch or PR…",
                "Set up worktrees…",
                "Clean up worktrees…",
                "Recently removed…",
                "Focus on this project",
                "Rename",
                "Change icon…",
                "Mute notifications",
                "Copy project link",
                "-Close project (nothing to close)",
            ]
        );
        let removed = |items: Vec<MenuItem<Pick>>| {
            (items.into_iter())
                .find(|i| i.label.as_ref() == "Recently removed…")
                .map(|i| (i.enabled, i.action))
        };
        assert_eq!(
            removed(project(true)),
            Some((true, Some(Pick::RecentlyRemoved(id.clone()))))
        );
        assert_eq!(removed(project(false)).map(|r| r.0), Some(true));
        assert_eq!(
            shown(&worktree_menu(
                &WorktreeRef {
                    project: id.clone(),
                    path: "/src/acme__worktrees/fix".into()
                },
                linked(WorktreeKind::Linked, Some("fix/x"), Some("main")),
            )),
            [
                "New agent",
                "New shell",
                "Open in editor",
                crate::open_in::REVEAL,
                "Copy path",
                "Copy worktree link",
                "Copy branch name",
                "Past sessions",
                "Processes…",
                "Rebase onto main",
                "Merge into main",
                "Create pull request…",
                "Change base…",
                "Merge into main and remove…",
                "Remove worktree…"
            ]
        );
        // The link names the exact checkout, the project's its main root.
        let link = |items: Vec<MenuItem<Pick>>, label: &str| {
            (items.into_iter())
                .find(|i| i.label.as_ref() == label)
                .and_then(|i| i.action)
        };
        if cfg!(unix) {
            assert_eq!(
                link(
                    worktree_menu(
                        &WorktreeRef {
                            project: id.clone(),
                            path: "/src/acme__worktrees/fix".into()
                        },
                        linked(WorktreeKind::Linked, Some("fix/x"), Some("main")),
                    ),
                    "Copy worktree link"
                ),
                Some(Pick::Copy(
                    "chasm://open?path=%2Fsrc%2Facme__worktrees%2Ffix".into()
                ))
            );
            assert_eq!(
                link(project(true), "Copy project link"),
                Some(Pick::Copy("chasm://open?path=%2Fsrc%2Facme".into()))
            );
        }
        // A detached HEAD has no branch to copy: the item says so.
        let fix = WorktreeRef {
            project: id.clone(),
            path: "/src/acme__worktrees/fix".into(),
        };
        let copy = |branch| {
            worktree_menu(&fix, linked(WorktreeKind::Linked, branch, None))
                .into_iter()
                .find(|i| i.label == "Copy branch name")
                .unwrap()
        };
        assert_eq!(copy(Some("fix/x")).action, Some(Pick::Copy("fix/x".into())));
        let detached = copy(None);
        assert!(!detached.enabled);
        assert_eq!(detached.detail.as_deref(), Some("detached"));
        // Nor a branch to merge.
        let merge = |kind, branch| {
            worktree_menu(&fix, linked(kind, branch, None))
                .into_iter()
                .find(|i| i.label == "Merge into its base and remove…")
                .unwrap()
        };
        let linked = merge(WorktreeKind::Linked, Some("fix/x"));
        assert_eq!(
            (linked.enabled, linked.action),
            (true, Some(Pick::MergeAndRemove))
        );
        assert!(!merge(WorktreeKind::Linked, None).enabled);
        assert!(!merge(WorktreeKind::Main, Some("main")).enabled);
    }

    #[test]
    fn rebase_merge_and_change_base_need_a_branch_with_nothing_on_its_way() {
        let fix = WorktreeRef {
            project: ProjectId("p".into()),
            path: "/src/acme__worktrees/fix".into(),
        };
        let landing = |menu: WorktreeMenu| {
            let items = shown(&worktree_menu(&fix, menu));
            (items.into_iter())
                .filter(|i| ["Rebase", "Merge", "Change"].iter().any(|w| i.contains(w)))
                .filter(|i| !i.contains("remove"))
                .collect::<Vec<_>>()
        };
        let topic = linked(WorktreeKind::Linked, Some("fix/x"), Some("develop"));
        assert_eq!(
            landing(topic),
            ["Rebase onto develop", "Merge into develop", "Change base…"]
        );
        assert_eq!(
            landing(WorktreeMenu {
                busy: Some("merging"),
                merge_busy: Some("merging"),
                ..topic
            }),
            [
                "-Rebase onto develop (merging)",
                "-Merge into develop (merging)",
                "Change base…"
            ]
        );
        assert_eq!(
            landing(WorktreeMenu {
                busy: Some("turn running"),
                ..topic
            }),
            [
                "-Rebase onto develop (turn running)",
                "Merge into develop",
                "Change base…"
            ]
        );
        assert_eq!(
            landing(linked(WorktreeKind::Linked, None, Some("develop"))),
            [
                "-Rebase onto develop (detached)",
                "-Merge into develop (detached)",
                "-Change base… (detached)"
            ]
        );
    }

    #[test]
    fn remote_file_and_worktree_menus_copy_remote_path_and_disable_local_actions() {
        let tmp = tempfile::tempdir().unwrap();
        let local_file = tmp.path().join("lib.rs");
        std::fs::write(&local_file, "fn main() {}\n").unwrap();
        let remote = crate::hosts::HostId::Remote(crate::hosts::ServerId::parse("srv-b").unwrap());

        // Same path exists locally on disk, but remote FileTarget must never stat it.
        let target = crate::file_actions::FileTarget::at_on(
            remote.clone(),
            tmp.path().to_str().unwrap(),
            tmp.path().to_str().unwrap(),
            local_file.to_str().unwrap(),
            None,
        );
        assert!(
            !target.exists,
            "remote FileTarget must never stat local disk"
        );
        let open = |blocked: Option<&str>| {
            let items = file_menu(&target, blocked.map(str::to_owned));
            let editor = items.iter().find(|i| i.label == OPEN_IN_EDITOR);
            editor.unwrap().enabled
        };
        assert!(open(None) && !open(Some("why")));
        let items = file_menu(&target, Some("why".into()));
        assert!(
            items
                .iter()
                .any(|i| i.label == "Copy remote path" && i.enabled)
        );
        let editor = items.iter().find(|i| i.label == "Open in editor").unwrap();
        assert!(!editor.enabled);
        assert_eq!(editor.detail.as_deref(), Some("why"));
        let reveal = items
            .iter()
            .find(|i| i.label == crate::open_in::REVEAL)
            .unwrap();
        assert!(!reveal.enabled);
        assert_eq!(reveal.detail.as_deref(), Some("remote"));

        let linked_target = crate::file_actions::FileTarget::linked_on(
            remote,
            Some(tmp.path().to_str().unwrap()),
            &local_file,
            None,
        );
        assert!(
            !linked_target.exists,
            "remote linked FileTarget must never stat local disk"
        );

        let wt = WorktreeRef {
            project: ProjectId("p".into()),
            path: tmp.path().to_str().unwrap().to_owned(),
        };
        let wt_items = worktree_menu(
            &wt,
            WorktreeMenu {
                remote: true,
                editor_blocked: Some("why"),
                ..linked(WorktreeKind::Main, Some("main"), None)
            },
        );
        assert!(
            wt_items
                .iter()
                .any(|i| i.label == "Copy remote path" && i.enabled)
        );
        assert!(wt_items.iter().all(|i| i.label != "Copy worktree link"));
        assert!(
            !wt_items
                .iter()
                .find(|i| i.label == "Open in editor")
                .unwrap()
                .enabled
        );
        assert!(
            !wt_items
                .iter()
                .find(|i| i.label == crate::open_in::REVEAL)
                .unwrap()
                .enabled
        );
    }

    #[test]
    fn a_branch_with_a_pull_request_opens_it_instead_of_creating_one() {
        let fix = WorktreeRef {
            project: ProjectId("p".into()),
            path: "/src/acme__worktrees/fix".into(),
        };
        let pr_item = |menu: WorktreeMenu| {
            worktree_menu(&fix, menu)
                .into_iter()
                .find(|i| i.label.contains("pull request"))
                .unwrap()
        };
        let topic = linked(WorktreeKind::Linked, Some("fix/x"), Some("main"));
        let create = pr_item(topic);
        assert_eq!(create.label, "Create pull request…");
        assert!(create.enabled);
        assert_eq!(create.action, Some(Pick::CreatePullRequest));
        // A turn or merge on the branch doesn't stop asking for one.
        assert!(
            pr_item(WorktreeMenu {
                busy: Some("merging"),
                ..topic
            })
            .enabled
        );
        assert!(
            !pr_item(WorktreeMenu {
                can_start: false,
                ..topic
            })
            .enabled
        );
        let detached = pr_item(linked(WorktreeKind::Linked, None, Some("main")));
        assert!(!detached.enabled);
        assert_eq!(detached.detail.as_deref(), Some("detached"));
        let url = "https://github.com/acme/app/pull/12";
        for kind in [WorktreeKind::Linked, WorktreeKind::Main] {
            let open = pr_item(WorktreeMenu {
                pr: Some(url),
                ..linked(kind, Some("fix/x"), Some("main"))
            });
            assert_eq!(open.label, "Open pull request");
            assert!(open.enabled);
            assert_eq!(open.action, Some(Pick::OpenUrl(url.into())));
        }
    }

    #[test]
    fn the_base_list_leaves_out_the_branch_and_checks_its_base() {
        let branches = ["develop", "fix/x", "main"].map(String::from);
        let items = base_menu(&branches, "fix/x", Some("main"));
        assert_eq!(items[0].label, "Base of fix/x");
        assert_eq!(shown(&items), ["develop", "main"]);
        let checked: Vec<_> = (items.iter()).filter(|i| i.checked).collect();
        assert_eq!(checked.len(), 1);
        assert_eq!(checked[0].action, Some(Pick::SetBase("main".into())));
        let alone = base_menu(&branches[1..2], "fix/x", None);
        assert_eq!(shown(&alone), ["-No other branch"]);
    }

    #[test]
    fn a_servers_web_links_open_and_its_files_are_copied() {
        let first = |uri: &str| {
            terminal_menu(Some(uri), None, false, None, true, true)[0]
                .action
                .clone()
        };
        let public = "https://example.com/docs".to_owned();
        assert_eq!(first(&public), Some(Pick::OpenUrl(public.clone())));
        let own = "http://localhost:3000/".to_owned();
        assert_eq!(first(&own), Some(Pick::OpenUrl(own.clone())));
        let copied = &terminal_menu(Some(&own), None, false, None, true, true)[1];
        assert_eq!(copied.label, "Copy remote URL");
        assert_eq!(copied.action, Some(Pick::Copy(own)));
        assert_eq!(
            first("file:///home/dev/index.html"),
            Some(Pick::Copy("/home/dev/index.html".into()))
        );
    }

    #[test]
    fn a_server_s_ports_open_copy_forward_and_stop() {
        let port = |port, web| crate::resources::LinePort {
            listener: chasm_protocol::Port {
                port,
                web,
                named_url: None,
            },
            raw_available: true,
            worktree: None,
            job: (1, 0),
        };
        let ports = [port(5173, Some(true)), port(5432, Some(false))];
        let shown = |server: &ServerPorts| {
            (port_items(&ports, Some(server)).into_iter())
                .map(|i| (i.label.to_string(), i.action.unwrap()))
                .collect::<Vec<_>>()
        };
        let mut server = ServerPorts {
            server: "build-box".into(),
            forwarded: Vec::new(),
        };
        let web = |pick| Pick::ServerPort(5173, pick);
        let database = |pick| Pick::ServerPort(5432, pick);
        assert_eq!(
            shown(&server),
            [
                ("Open :5173".into(), web(PortPick::Open)),
                ("Copy URL".into(), web(PortPick::CopyUrl)),
                (
                    "Forward :5432 to this machine".into(),
                    database(PortPick::Forward)
                ),
            ]
        );
        server.forwarded = [(5173, 5174), (5432, 5432)]
            .map(|(remote, local)| chasm_client::tunnel::Forwarded { remote, local })
            .to_vec();
        assert_eq!(
            shown(&server),
            [
                ("Open :5173".into(), web(PortPick::Open)),
                ("Copy URL".into(), web(PortPick::CopyUrl)),
                ("Stop forwarding :5173".into(), web(PortPick::Stop)),
                ("Copy localhost:5432".into(), database(PortPick::CopyHost)),
                ("Stop forwarding :5432".into(), database(PortPick::Stop)),
            ]
        );
    }

    #[test]
    fn terminal_context_copy_is_independent_of_selection() {
        let to = AddTo::New(None);
        for selected in [false, true] {
            let items = terminal_menu(None, selected.then_some(&to), true, None, true, false);
            let has = |label: &str, pick| {
                items.iter().any(|item| {
                    item.enabled && item.label == label && item.action == Some(Pick::Terminal(pick))
                })
            };
            assert!(has(
                "Copy recent terminal context",
                TerminalPick::CopyRecentContext
            ));
            assert_eq!(has("Copy", TerminalPick::Copy), selected);
            assert_eq!(has("Add to a new chat", TerminalPick::AddToChat), selected);
        }
    }

    #[test]
    fn a_terminal_s_menu_names_the_chat_its_selection_goes_to() {
        let label = |title: &str, addable| {
            let to = AddTo::Chat {
                session: format!("{:026}", 1).parse().unwrap(),
                title: title.into(),
            };
            let items = terminal_menu(None, Some(&to), addable, None, true, false);
            let add = Some(Pick::Terminal(TerminalPick::AddToChat));
            let item = items.iter().find(|i| i.action == add).unwrap();
            (item.label.to_string(), item.enabled)
        };
        assert_eq!(
            label("Fix login", true),
            ("Add to 'Fix login'".into(), true)
        );
        // Its chat closed while it was open: it still says which.
        assert_eq!(
            label("Fix login", false),
            ("Add to 'Fix login'".into(), false)
        );
        assert_eq!(
            label(
                "Fix the login page's\nredirect after a session expires",
                true
            )
            .0,
            "Add to 'Fix the login page's redirect…'"
        );
    }

    #[test]
    fn a_terminal_s_menu_offers_to_send_under_adding() {
        let to = AddTo::Chat {
            session: format!("{:026}", 1).parse().unwrap(),
            title: "Fix login".into(),
        };
        let send = |enabled| SendItem {
            key: Some("⌘↩".into()),
            enabled,
        };
        for enabled in [true, false] {
            let items = terminal_menu(None, Some(&to), true, Some(send(enabled)), true, false);
            let at = (items.iter())
                .position(|i| i.action == Some(Pick::Terminal(TerminalPick::AddToChat)))
                .unwrap();
            let item = &items[at + 1];
            assert_eq!(item.label, "Send to 'Fix login'");
            assert_eq!(item.detail.as_deref(), Some("⌘↩"));
            assert_eq!(item.enabled, enabled);
        }
        let items = terminal_menu(None, Some(&to), true, None, true, false);
        let sends = Some(Pick::Terminal(TerminalPick::SendToChat));
        assert!(items.iter().all(|i| i.action != sends));
    }

    #[test]
    fn a_session_s_menu_stops_its_turn_only_while_one_runs() {
        let stops = |status| {
            let row = row(status);
            let items = session_menu(
                &row,
                ctx(),
                &AgentProcess::default(),
                &SessionPlace::default(),
                &now(),
            );
            (items.iter()).any(|i| i.action == Some(Pick::StopTurn(row.id)))
        };
        assert!(stops(SessionStatus::Working {}));
        assert!(stops(SessionStatus::Blocked {}));
        assert!(!stops(SessionStatus::Idle {}));
        let blank = AgentRow {
            titled: false,
            ..row(SessionStatus::New {})
        };
        let place = SessionPlace {
            split_blocked: Some("selected in its tab"),
            worker: true,
            ..SessionPlace::default()
        };
        let items = shown(&session_menu(
            &blank,
            ctx(),
            &AgentProcess::default(),
            &place,
            &now(),
        ));
        assert_eq!(
            items[..3],
            [
                "-Open in split right (selected in its tab)",
                "-Fork (nothing to fork yet)",
                "Hand over to…"
            ]
        );
    }

    #[test]
    fn archive_is_disabled_while_chasmd_would_refuse_it() {
        let archive = |row: &AgentRow, cx: MenuCtx| {
            shown(&session_menu(
                row,
                cx,
                &AgentProcess::default(),
                &SessionPlace::default(),
                &now(),
            ))
            .last()
            .unwrap()
            .clone()
        };
        assert_eq!(
            archive(&row(SessionStatus::Idle {}), ctx()),
            "Archive (stops the agent, hides the session)"
        );
        assert_eq!(
            archive(&row(crate::sidebar::model::ended_status()), ctx()),
            "Archive (hides the session)"
        );
        assert_eq!(
            archive(&row(SessionStatus::Working {}), ctx()),
            "-Archive (turn running)"
        );
        assert_eq!(
            archive(&row(SessionStatus::Blocked {}), ctx()),
            "-Archive (waiting for you)"
        );
        let asks = AgentRow {
            open_request: Some("Run ls?".into()),
            open_request_ids: Vec::new(),
            ..row(SessionStatus::Idle {})
        };
        assert_eq!(archive(&asks, ctx()), "-Archive (waiting for you)");
        let queued = AgentRow {
            queued: 1,
            background: None,
            ..row(SessionStatus::Idle {})
        };
        assert_eq!(
            archive(&queued, ctx()),
            "Archive (stashes its queued prompt)"
        );
        let sending = MenuCtx {
            sending: true,
            ..ctx()
        };
        assert_eq!(
            archive(&row(SessionStatus::Idle {}), sending),
            "-Archive (prompt on its way)"
        );
        // A saved draft doesn't keep it.
        let draft = AgentRow {
            draft: true,
            ..row(SessionStatus::Idle {})
        };
        assert_eq!(
            archive(&draft, ctx()),
            "Archive (stops the agent, hides the session)"
        );
    }

    #[test]
    fn snoozes_stay_while_archive_is_busy_and_wake_shows_when_snoozed() {
        let working = row(SessionStatus::Working {});
        let items = shown(&session_menu(
            &working,
            ctx(),
            &AgentProcess::default(),
            &SessionPlace::default(),
            &now(),
        ));
        assert_eq!(
            items,
            [
                "Open in split right",
                "Fork",
                "Hand over to…",
                "Move to worktree…",
                "Rename",
                "Copy session link",
                "Copy debug info",
                "In 3 hours (17:30)",
                "This evening (19:00)",
                "Tomorrow (Fri 9:00)",
                "Next week (Mon 9:00)",
                "Another time…",
                "Until it needs you",
                "Until I wake it",
                "Stop turn",
                "-Stop the agent's process (mid-turn)",
                "-Archive (turn running)",
            ]
        );
        let snoozed = AgentRow {
            disposition: Some(Disposition::Snoozed {
                until: SnoozeUntil::UntilNeeded {},
                since_ms: 0,
            }),
            ..row(SessionStatus::Idle {})
        };
        let items = session_menu(
            &snoozed,
            ctx(),
            &AgentProcess::default(),
            &SessionPlace::default(),
            &now(),
        );
        assert!(
            items
                .iter()
                .any(|i| i.label.as_ref() == "Snooze again until")
        );
        assert!(shown(&items).contains(&"Wake".to_owned()));
        let wake = items.iter().find(|i| i.label.as_ref() == "Wake").unwrap();
        assert_eq!(wake.action, Some(Pick::Act(snoozed.id, FocusOp::Wake)));
        let hold = items
            .iter()
            .find(|i| i.label.as_ref() == "Until I wake it")
            .unwrap();
        let until = SnoozeUntil::UntilWoken {};
        assert_eq!(
            hold.action,
            Some(Pick::Act(snoozed.id, FocusOp::Snooze(until)))
        );
        assert_eq!(snoozed_until(&until, &now()), "Snoozed until you wake it");
    }

    #[test]
    fn a_chosen_worktrees_menu_removes_the_linked_ones_and_says_what_it_skips() {
        let w = |path: &str| WorktreeRef {
            project: ProjectId("p".into()),
            path: path.into(),
        };
        let (main, a, b) = (w("/p"), w("/p/a"), w("/p/b"));
        let items = worktrees_menu(
            &[
                (&main, WorktreeKind::Main),
                (&a, WorktreeKind::Linked),
                (&b, WorktreeKind::Linked),
            ],
            true,
        );
        assert_eq!(items[0].label.as_ref(), "3 worktrees");
        assert_eq!(items[1].action, Some(Pick::Copy("/p\n/p/a\n/p/b".into())));
        let remove = items.last().unwrap();
        assert_eq!(remove.label.as_ref(), "Remove 2 of 3 worktrees…");
        assert_eq!(remove.detail.as_deref(), Some("skips 1 main checkout"));
        assert!(remove.enabled);
        assert_eq!(
            remove.action,
            Some(Pick::RemoveWorktrees(vec![a.clone(), b.clone()]))
        );

        let all = worktrees_menu(
            &[(&a, WorktreeKind::Linked), (&b, WorktreeKind::Linked)],
            true,
        );
        let remove = all.last().unwrap();
        assert_eq!(remove.label.as_ref(), "Remove 2 worktrees…");
        assert_eq!(remove.detail, None);

        let offline = worktrees_menu(
            &[(&a, WorktreeKind::Linked), (&b, WorktreeKind::Linked)],
            false,
        );
        assert!(!offline.last().unwrap().enabled);
        let none = worktrees_menu(&[(&main, WorktreeKind::Main)], true);
        assert!(!none.last().unwrap().enabled);
    }

    #[test]
    fn a_removal_counts_what_it_leaves_out() {
        let w = |path: &str| WorktreeRef {
            project: ProjectId("p".into()),
            path: path.into(),
        };
        let (main, folder, a) = (w("/p"), w("/f"), w("/p/a"));
        let rows = [
            (&main, WorktreeKind::Main),
            (&folder, WorktreeKind::Folder),
            (&a, WorktreeKind::Linked),
        ];
        let some = Removal::of(&rows, 2);
        assert_eq!(some.worktrees, std::slice::from_ref(&a));
        assert_eq!(some.label(), "Remove 1 of 5 worktrees…");
        assert_eq!(
            some.skipped.as_deref(),
            Some("1 main checkout, 1 project folder, 2 sessions outside a worktree")
        );
        let none = Removal::of(&rows[..2], 0).item(true);
        assert_eq!(none.label.as_ref(), "Remove worktrees…");
        assert!(!none.enabled);
        assert!(!Removal::of(&rows, 0).item(false).enabled);
    }

    #[test]
    fn a_chosen_menu_acts_on_each_session_that_can_and_says_what_it_skips() {
        let id =
            |n: u16| -> SessionId { format!("01JEB6Q8Z3M4N5P6Q7R8S9T{n:03}").parse().unwrap() };
        let unread = AgentRow {
            id: id(1),
            completed: true,
            effective: Some(chasm_protocol::EffectiveAttention {
                rank: AttentionRank::FinishedUnread,
                reason: chasm_protocol::AttentionReason::TurnCompleted {},
                cause_id: "turn".into(),
                cause_ms: 0,
            }),
            ..row(SessionStatus::Idle {})
        };
        let read = AgentRow {
            id: id(2),
            completed: true,
            ..row(SessionStatus::Idle {})
        };
        let working = AgentRow {
            id: id(3),
            ..row(SessionStatus::Working {})
        };
        let items = chosen_menu(
            &[&unread, &read, &working],
            ChosenWorkers::default(),
            |_| ctx(),
            &now(),
        );
        assert_eq!(items[0].label.as_ref(), "3 sessions");
        assert_eq!(
            items[1].action,
            Some(Pick::ActAll(vec![id(1)], FocusOp::MarkRead))
        );
        assert_eq!(items[1].label.as_ref(), "Mark 1 as read");
        assert!(items.iter().any(|i| i.label.as_ref() == "Snooze 3 until"));
        let hold = items
            .iter()
            .find(|i| i.label.as_ref() == "Until I wake it")
            .unwrap();
        assert_eq!(
            hold.action,
            Some(Pick::ActAll(
                vec![id(1), id(2), id(3)],
                FocusOp::Snooze(SnoozeUntil::UntilWoken {})
            ))
        );
        let archive = items.last().unwrap();
        assert_eq!(archive.label.as_ref(), "Archive 2 of 3 sessions");
        assert_eq!(archive.detail.as_deref(), Some("1 turn running"));
        assert_eq!(
            archive.action,
            Some(Pick::ActAll(vec![id(1), id(2)], FocusOp::Archive))
        );
        assert!(finished(&unread, ctx()) && finished(&read, ctx()));
        assert!(!finished(&working, ctx()));
        // Done with its turn, but to be woken again.
        let mut armed = read.clone();
        armed.armed = Some(chasm_protocol::Armed {
            ci: true,
            ..Default::default()
        });
        assert!(!finished(&armed, ctx()));
        let offline = chosen_menu(
            &[&read, &working],
            ChosenWorkers::default(),
            |_| MenuCtx::default(),
            &now(),
        );
        assert!(
            offline
                .iter()
                .filter(|i| i.action.is_some())
                .all(|i| !i.enabled)
        );
    }

    #[test]
    fn a_project_archives_its_finished_sessions_before_its_close() {
        let pid = ProjectId("p".into());
        let closing = super::super::close::Closing::default();
        let items = || project_menu(acme(&pid), &closing, true, FocusItem::Focus, &[]);
        let last_two =
            |items: Vec<MenuItem<Pick>>| shown(&items)[shown(&items).len() - 2..].to_vec();
        assert_eq!(
            last_two(with_finished(
                items(),
                vec![row(SessionStatus::Idle {}).id],
                true
            )),
            [
                "Archive finished sessions (1 session)",
                "-Close project (nothing to close)"
            ]
        );
        assert_eq!(
            last_two(with_finished(items(), Vec::new(), true))[0],
            "-Archive finished sessions (none finished)"
        );
    }

    #[test]
    fn a_read_agent_is_marked_unread_and_a_finished_one_read() {
        let first = |row: &AgentRow| {
            session_menu(
                row,
                ctx(),
                &AgentProcess::default(),
                &SessionPlace::default(),
                &now(),
            )[0]
            .clone()
        };
        let idle = AgentRow {
            completed: true,
            ..row(SessionStatus::Idle {})
        };
        let item = first(&idle);
        assert_eq!(item.label.as_ref(), "Mark as unread");
        assert_eq!(item.action, Some(Pick::Act(idle.id, FocusOp::MarkUnread)));
        let finished = AgentRow {
            effective: Some(chasm_protocol::EffectiveAttention {
                rank: AttentionRank::FinishedUnread,
                reason: chasm_protocol::AttentionReason::TurnCompleted {},
                cause_id: "turn".into(),
                cause_ms: 0,
            }),
            ..row(SessionStatus::Idle {})
        };
        let item = first(&finished);
        assert_eq!(item.label.as_ref(), "Mark as read");
        assert_eq!(item.action, Some(Pick::Act(finished.id, FocusOp::MarkRead)));
        // Not while it works, waits on the user or is set aside.
        let neither = |row: &AgentRow| {
            !shown(&session_menu(
                row,
                ctx(),
                &AgentProcess::default(),
                &SessionPlace::default(),
                &now(),
            ))
            .iter()
            .any(|l| l.starts_with("Mark as"))
        };
        assert!(neither(&row(SessionStatus::Working {})));
        assert!(neither(&row(SessionStatus::Blocked {})));
        // Nor before a turn of it completed: none yet, or one interrupted.
        assert!(neither(&row(SessionStatus::Idle {})));
        let failed = AgentRow {
            effective: Some(chasm_protocol::EffectiveAttention {
                rank: AttentionRank::NeedsYou,
                reason: chasm_protocol::AttentionReason::TurnFailed {
                    message: "x".into(),
                },
                cause_id: "turn".into(),
                cause_ms: 0,
            }),
            ..row(SessionStatus::Idle {})
        };
        assert!(neither(&failed));
        let archived = AgentRow {
            disposition: Some(Disposition::Archived { since_ms: 0 }),
            ..finished.clone()
        };
        assert!(neither(&archived));
    }

    #[test]
    fn nothing_can_be_picked_while_chasmd_is_away_or_one_is_on_its_way() {
        let idle = AgentRow {
            completed: true,
            ..row(SessionStatus::Idle {})
        };
        for cx in [
            MenuCtx {
                can_act: false,
                ..ctx()
            },
            MenuCtx {
                pending: true,
                ..ctx()
            },
        ] {
            let items = session_menu(
                &idle,
                cx,
                &AgentProcess::default(),
                &SessionPlace::default(),
                &now(),
            );
            // Copying what chasmd knows waits for nothing but chasmd, and
            // copying the link for nothing at all.
            let copy = |i: &&MenuItem<Pick>| i.label == "Copy debug info";
            let link = |i: &&MenuItem<Pick>| i.label == "Copy session link";
            assert!(
                (items.iter())
                    .filter(|i| !copy(i) && !link(i))
                    .all(|i| !i.enabled)
            );
            assert_eq!(items.iter().find(copy).unwrap().enabled, cx.can_act);
            let link = items.iter().find(link).unwrap();
            assert!(link.enabled);
            assert_eq!(link.action, Some(Pick::CopySessionLink(idle.id)));
            // Disabled items stay items, not separators.
            assert_eq!(shown(&items).len(), 17);
        }
    }

    #[test]
    fn stop_names_what_it_frees_and_what_keeps_it_running() {
        let stop = |row: &AgentRow, process: &AgentProcess| {
            let items = shown(&session_menu(
                row,
                ctx(),
                process,
                &SessionPlace::default(),
                &now(),
            ));
            (items.iter())
                .filter(|i| i.contains("process") || i.contains("not running"))
                .cloned()
                .collect::<Vec<_>>()
        };
        let idle = row(SessionStatus::Idle {});
        let frees = AgentProcess {
            frees: Some(412 * 1024 * 1024),
            ..AgentProcess::default()
        };
        assert_eq!(
            stop(&idle, &frees),
            ["Stop the agent's process · frees 412 MB"]
        );
        let busy = AgentProcess {
            blocker: Some("npm test is running".into()),
            ..frees.clone()
        };
        assert_eq!(
            stop(&idle, &busy),
            ["-Stop the agent's process · frees 412 MB (npm test is running)"]
        );
        let queued = AgentRow {
            queued: 1,
            background: None,
            ..idle.clone()
        };
        assert_eq!(
            stop(&queued, &frees),
            ["-Stop the agent's process · frees 412 MB (prompt queued)"]
        );
        assert_eq!(
            stop(&row(crate::sidebar::model::ended_status()), &frees),
            ["-Agent not running (starts when you send)"]
        );
        let flagged = AgentProcess {
            flagged: Some((7, 9)),
            ..frees
        };
        let items = session_menu(&idle, ctx(), &flagged, &SessionPlace::default(), &now());
        let dismiss = items
            .iter()
            .find(|i| i.label.as_ref() == "Don't flag its process")
            .unwrap();
        assert_eq!(
            dismiss.action,
            Some(Pick::DismissRunaway {
                pid: 7,
                start_us: 9
            })
        );
    }

    #[test]
    fn side_chats_menu_disables_rows_instead_of_separators_when_disconnected() {
        let now_ms = 5 * 60_000;
        let row = AgentRow {
            title: "side".into(),
            ..row(SessionStatus::Idle {})
        };
        let items = side_chats_menu(&[&row], false, now_ms);
        assert!(items[0].heading);
        assert_eq!(items[1].label, "side");
        assert_eq!(items[1].action, Some(Pick::ReopenSideChat(row.id)));
        assert!(!items[1].enabled);
    }

    #[test]
    fn project_menu_offers_rename_for_git_and_folder_not_home() {
        let id = ProjectId("p".into());
        let closing = super::super::close::Closing::default();
        let make = |kind, can_act| {
            project_menu(
                MenuProject {
                    id: &id,
                    name: "app",
                    kind,
                    root: "/src/app/master",
                    muted: false,
                    icons: true,
                    can_start: true,
                },
                &closing,
                can_act,
                FocusItem::Focus,
                &[],
            )
        };

        for kind in [ProjectKind::Git, ProjectKind::Folder] {
            let items = make(kind, true);
            assert!(items.iter().any(|i| i.label.as_ref() == "Rename"
                && i.enabled
                && i.action == Some(Pick::RenameProject(id.clone()))));
        }

        let offline = make(ProjectKind::Git, false);
        let item = offline
            .iter()
            .find(|i| i.label.as_ref() == "Rename")
            .unwrap();
        assert!(!item.enabled);
        assert_eq!(item.detail.as_deref(), Some("chasmd isn't available"));

        let home = make(ProjectKind::Home, true);
        assert!(!home.iter().any(|i| i.label.as_ref() == "Rename"));
    }

    #[test]
    fn every_project_s_menu_mutes_and_unmutes_it() {
        let id = ProjectId("acme".into());
        let closing = Default::default();
        for kind in [ProjectKind::Git, ProjectKind::Folder, ProjectKind::Home] {
            for muted in [false, true] {
                let row = |can_act| {
                    let project = MenuProject {
                        kind,
                        muted,
                        ..acme(&id)
                    };
                    project_menu(project, &closing, can_act, FocusItem::Focus, &[])
                        .into_iter()
                        .find(|i| i.action == Some(Pick::MuteProject(id.clone(), !muted)))
                        .unwrap()
                };
                let label = match muted {
                    true => "Unmute notifications",
                    false => "Mute notifications",
                };
                assert_eq!(row(true).label, label);
                assert!(row(true).enabled);
                assert!(!row(false).enabled);
            }
        }
    }

    #[test]
    fn a_projects_icon_changes_only_while_icons_show() {
        let id = ProjectId("acme".into());
        let offers = |icons| {
            let project = MenuProject { icons, ..acme(&id) };
            let closing = Default::default();
            project_menu(project, &closing, true, FocusItem::Focus, &[])
                .iter()
                .any(|i| i.action == Some(Pick::ChangeIcon(id.clone())))
        };
        assert!(offers(true));
        assert!(!offers(false));
    }

    #[test]
    fn a_projects_icon_menu_checks_the_one_it_has() {
        let image = |path: &str| ProjectImage {
            path: path.into(),
            dark: None,
            modified_ms: 0,
        };
        let checked = |icon: Option<ProjectIcon>| {
            let project = ProjectGroup {
                worktrees_unread: false,
                muted: false,
                id: ProjectId("p".into()),
                name: "app".into(),
                root: "/src/app".into(),
                kind: ProjectKind::Git,
                last_harness: None,
                profile: None,
                worktrees: Vec::new(),
                former: Vec::new(),
                icon,
                images: vec![
                    image("/src/app/docs/favicon.svg"),
                    image("/src/app/icon.png"),
                ],
                github: None,
                loose: Vec::new(),
                loose_shells: Vec::new(),
            };
            let shown = Automatic::Image(&project.images[0]);
            let items = icon_menu(&project, true, Some(shown), |_| None);
            assert_eq!(items[1].detail.as_deref(), Some("docs/favicon.svg"));
            let items = icon_menu(&project, true, Some(Automatic::Letter), |_| None);
            assert_eq!(items[1].detail.as_deref(), Some("first letter"));
            let checked: Vec<_> = (items.iter().filter(|i| i.checked))
                .map(|i| i.label.to_string())
                .collect();
            checked
        };
        let file = |path: &str| Some(ProjectIcon::Image { path: path.into() });
        assert_eq!(checked(None), ["Automatic"]);
        assert_eq!(checked(Some(ProjectIcon::Letter {})), ["First letter"]);
        let emoji = |emoji: &str| {
            Some(ProjectIcon::Emoji {
                emoji: emoji.into(),
            })
        };
        assert_eq!(checked(emoji("🏠")), ["Emoji…"]);
        assert_eq!(checked(emoji("🇫🇮")), ["Emoji…"]);
        assert_eq!(checked(file("/src/app/icon.png")), ["icon.png"]);
        assert_eq!(checked(file("/elsewhere/a.png")), ["Choose image…"]);
    }

    #[test]
    fn a_projects_icon_menu_ends_with_asking_an_agent() {
        for kind in [ProjectKind::Git, ProjectKind::Folder, ProjectKind::Home] {
            for icon in [None, Some(ProjectIcon::Letter {})] {
                for can_act in [true, false] {
                    let project = ProjectGroup {
                        worktrees_unread: false,
                        muted: false,
                        id: ProjectId("p".into()),
                        name: "app".into(),
                        root: "/src/app".into(),
                        kind,
                        last_harness: None,
                        profile: None,
                        worktrees: Vec::new(),
                        former: Vec::new(),
                        icon: icon.clone(),
                        images: Vec::new(),
                        github: None,
                        loose: Vec::new(),
                        loose_shells: Vec::new(),
                    };
                    let items = icon_menu(&project, can_act, None, |_| None);
                    let [.., image, ask] = &items[..] else {
                        panic!("too few rows")
                    };
                    assert_eq!(image.label.as_ref(), "Choose image…");
                    assert_eq!(ask.label.as_ref(), "Ask an agent to make one…");
                    assert_eq!(ask.action, Some(Pick::AskForIcon(project.id.clone())));
                    assert_eq!((ask.enabled, ask.checked), (can_act, false));
                }
            }
        }
    }

    #[test]
    fn remote_host_menu_adapts_actions_to_connection_status() {
        use crate::hosts::{HostStatus, ServerId};
        let sid = ServerId::parse("srv-build").unwrap();

        let ready = remote_host_menu(
            &sid,
            "build",
            "dev@build.lan",
            &HostStatus::Ready,
            &[],
            true,
        );
        assert!(ready.iter().any(|i| i.label.as_ref() == "Open project…"
            && i.enabled
            && i.action == Some(Pick::OpenRemoteProject(sid.clone()))));
        assert!(ready.iter().any(|i| i.label.as_ref() == "Disconnect"
            && i.enabled
            && i.action == Some(Pick::DisconnectServer(sid.clone()))));
        assert!(ready.iter().any(|i| i.label.as_ref() == "Server settings…"
            && i.enabled
            && i.action == Some(Pick::ServerSettings(sid.clone()))));
        assert!(
            ready
                .iter()
                .any(|i| i.label.as_ref() == "Copy SSH destination"
                    && i.enabled
                    && i.action == Some(Pick::Copy("dev@build.lan".to_owned())))
        );

        let disconnected = remote_host_menu(
            &sid,
            "build",
            "dev@build.lan",
            &HostStatus::ExplicitlyDisconnected,
            &[],
            false,
        );
        let open = disconnected
            .iter()
            .find(|i| i.label.as_ref() == "Open project…")
            .unwrap();
        assert!(!open.enabled);
        assert_eq!(open.detail.as_deref(), Some("Disconnected"));
        assert!(disconnected.iter().any(|i| i.label.as_ref() == "Reconnect"
            && i.enabled
            && i.action == Some(Pick::ReconnectServer(sid.clone()))));
        assert!(
            !disconnected
                .iter()
                .any(|i| i.label.as_ref() == "Disconnect")
        );
    }
}
