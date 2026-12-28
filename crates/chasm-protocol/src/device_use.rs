//! Looking at and acting on a worktree's device: what `chasm device look`,
//! `tap` and the like ask, and what they tell.
//!
//! These go as [`ctl::Request::Device`](crate::ctl::Request::Device) and
//! are never stored, as an [`Action`](crate::Action) and its result are:
//! what is typed may be a secret, and a repeated input is another input. Only
//! how an app was launched last is kept, to launch it so again. An answer
//! that doesn't arrive leaves open whether the device was acted on.
//!
//! Text from the device in a [`DeviceReport`] is free of control characters
//! and of limited length. It is what an app says, never what Chasm does.

use std::collections::BTreeMap;
use std::fmt;

use chasm_model::SessionId;
use serde::{Deserialize, Serialize};

use crate::index::is_default;
use crate::{
    DeviceAppearance, DeviceInspection, DeviceLocation, DevicePart, DeviceSettings, DeviceSource,
    WorktreeRef,
};

/// The longest link a device opens, in bytes. `simctl` cuts a longer one and
/// says nothing.
pub const DEVICE_LINK_MAX: usize = 2047;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceUse {
    /// Whose device: `None` for that of the worktree `from` works in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<WorktreeRef>,
    /// The agent that asks, which reaches only its own worktree's device.
    /// `None` for the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<SessionId>,
    /// The user does it in the device's pane, as good as by hand: launching
    /// an app or opening a link takes control as a touch does, at once and
    /// to keep, and [`DeviceReport::message`] is for people.
    #[serde(default, skip_serializing_if = "is_default")]
    pub by_hand: bool,
    pub verb: DeviceVerb,
}

/// Where an element is named, it is by the reference a [`DeviceElement`]
/// had (`e12`), by what it says, or as a place on the screen in points
/// (`120,340`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceVerb {
    /// What is on the screen.
    Look {
        /// Only this element and what is in it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        of: Option<String>,
        /// Every element with its place, also those outside the screen.
        #[serde(default, skip_serializing_if = "is_default")]
        all: bool,
        /// With where in the project each element comes from.
        #[serde(default, skip_serializing_if = "is_default")]
        source: bool,
    },
    /// Where in the project what is at an element or a place comes from,
    /// with what it is in.
    Source {
        of: String,
    },
    /// Everything on the screen with its source, for a person to point at.
    Inspect {},
    Screenshot {},
    /// The device's log and crashes, by default since the agent's last
    /// action began.
    Logs {
        /// A [`DeviceLogs::next`]; 0 for all there is.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        since: Option<u64>,
        /// Only lines with this in them, in any case.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        find: Option<String>,
        /// At most this many lines, the latest.
        lines: u32,
    },
    Act {
        input: DeviceInput,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expect: Option<DeviceExpect>,
        /// How long to wait for the screen to settle and for what is
        /// expected.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit_ms: Option<u32>,
    },
    /// Set the device up. It is done once the device says so, whatever that
    /// changes on the screen.
    Set {
        setting: DeviceSetting,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expect: Option<DeviceExpect>,
        /// How long to wait for what is expected.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit_ms: Option<u32>,
    },
    /// How the device is set up.
    Settings {},
    /// How each of [`DEVICE_SERVICES`](crate::DEVICE_SERVICES) stands for
    /// an app.
    Permissions {
        bundle: String,
    },
    /// Where an app keeps its data.
    Data {
        bundle: String,
    },
    /// Ask the user for control they have. The answer is a prompt to the
    /// agent.
    Ask {
        why: String,
    },
}

impl DeviceVerb {
    /// Whether it launches an app.
    pub fn launches(&self) -> bool {
        matches!(
            self,
            Self::Act {
                input: DeviceInput::Launch { .. } | DeviceInput::Relaunch {},
                ..
            }
        )
    }

    /// Whether it changes anything on the device.
    pub fn acts(&self) -> bool {
        matches!(self, Self::Act { .. } | Self::Set { .. })
    }
}

/// Something of a device that stays as it is set, or is there from then on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceSetting {
    Appearance {
        to: DeviceAppearance,
    },
    TextSize {
        /// One of [`DEVICE_TEXT_SIZES`](crate::DEVICE_TEXT_SIZES).
        to: String,
    },
    Permission {
        /// The name of one of [`DEVICE_SERVICES`](crate::DEVICE_SERVICES).
        service: String,
        bundle: String,
        to: DevicePermission,
    },
    /// Where the device says it is; `None` for nowhere.
    Location {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<DeviceLocation>,
    },
    AddPhotos {
        /// The absolute paths of photos and videos.
        files: Vec<String>,
    },
    /// End an app.
    Quit {
        bundle: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DevicePermission {
    Allow,
    Deny,
    /// The app has to ask, as if it never had.
    Ask,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceInput {
    Tap {
        on: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hold_ms: Option<u32>,
        /// Once more right after, as one double tap. Not with `hold_ms`.
        #[serde(default, skip_serializing_if = "is_default")]
        twice: bool,
    },
    /// Moves a finger from one element or place to another, where it comes
    /// to rest before it is lifted.
    Drag {
        from: String,
        /// If `from` is a slider, it may be a share of that, such as `75%`.
        to: String,
        /// How long the finger rests before it goes, as to pick up a row.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hold_ms: Option<u32>,
    },
    /// Two fingers that part or meet.
    Pinch {
        on: String,
        /// How large what is there is to get, 100 being as it is.
        percent: u32,
    },
    /// Replaces what the field holds, unless it `append`s.
    Type {
        into: String,
        text: DeviceText,
        #[serde(default, skip_serializing_if = "is_default")]
        append: bool,
        /// Never recorded nor shown again, whatever field it goes into.
        #[serde(default, skip_serializing_if = "is_default")]
        secret: bool,
    },
    /// A key or chord such as `enter` or `cmd+a`, or a button of the
    /// device such as `home`.
    Press {
        key: String,
    },
    /// Brings what lies in this direction into view.
    Scroll {
        to: DeviceSide,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on: Option<String>,
        /// Goes on until this is on the screen, or nothing moves anymore.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until: Option<String>,
    },
    /// Moves a finger in this direction.
    Swipe {
        to: DeviceSide,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on: Option<String>,
    },
    /// The app's way back: its back button, else a swipe from the left
    /// edge.
    Back {},
    Rotate {
        to: DeviceTurn,
    },
    OpenUrl {
        /// At most [`DEVICE_LINK_MAX`] bytes.
        url: String,
    },
    /// Launch an app, ending the one that runs.
    Launch {
        bundle: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        args: Vec<String>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        env: BTreeMap<String, String>,
    },
    /// Launch the app that was launched last on the device again
    /// ([`DeviceRow::launched`](crate::DeviceRow::launched)), as it was then.
    Relaunch {},
    /// Only wait.
    Wait {},
}

/// Text to type. Printing it shows only that it is there.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DeviceText(pub String);

impl fmt::Debug for DeviceText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<text>")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceSide {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceTurn {
    Portrait,
    PortraitUpsideDown,
    LandscapeLeft,
    LandscapeRight,
}

/// Part of what an element on the screen says, whatever its case, or its
/// whole identifier.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceExpect {
    Appears(String),
    Disappears(String),
}

/// What came of a [`DeviceUse`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeviceReport {
    pub outcome: DeviceOutcome,
    /// What happened, in a sentence or two of Chasm's. Empty for what was done
    /// by hand and failed for a reason that only a tool's words tell.
    pub message: String,
    /// What to do about it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub next: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<DeviceExpected>,
    /// Crashes, and errors the app logged, since the action began.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
    /// How the screen differs from what the agent was last shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes: Option<DeviceChanges>,
    /// The screen as it is, instead of `changes` where most of it is new.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen: Option<DeviceScreen>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logs: Option<DeviceLogs>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<DevicePicture>,
    /// What [`DeviceVerb::Source`] asked about first, then what it is in.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<DevicePart>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inspection: Option<Box<DeviceInspection>>,
    /// How the device is set up, after a look, a launch and
    /// [`DeviceVerb::Settings`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<DeviceSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<DeviceData>,
    /// What [`DeviceVerb::Permissions`] asked, a service each.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub permissions: Vec<(String, DevicePermissionIs)>,
    /// The names of the files that should have come into the library and
    /// didn't, each as often as files of it are missing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left_out: Vec<String>,
}

/// How a service stands for an app.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DevicePermissionIs {
    Allowed,
    Denied,
    /// The app has to ask.
    NotAsked,
    /// Allowed only what the user chose, such as some photos.
    Limited,
    /// The location while the app is used, and so not at any time.
    WhileUsed,
    /// The device doesn't tell.
    Unknown,
}

/// Where an app keeps its data on the Mac's disk.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceData {
    pub folder: String,
    /// The folders it shares with other apps, by their app group.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub groups: BTreeMap<String, String>,
    /// The shell command that, with a key and a value after it, sets one of
    /// its preferences. The system keeps those in memory, so that an app
    /// doesn't see a changed file.
    pub defaults: String,
    /// The app runs, and may change them any time.
    #[serde(default, skip_serializing_if = "is_default")]
    pub running: bool,
}

/// How it went, for programs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceOutcome {
    /// It was done, and what was expected held.
    Done,
    /// It was done, and what was expected didn't hold.
    Unmet,
    /// The device wasn't touched. Asking again, corrected, is safe.
    NotDone,
    /// The device was or may have been acted on and what that led to isn't
    /// known. Asking again isn't safe before looking.
    Unsure,
    /// The user or another agent has control.
    NotInControl,
    /// The device can't be used now.
    NoDevice,
    /// It was done, and the app crashed or quit.
    Crashed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceExpected {
    pub what: DeviceExpect,
    /// `None` if the action ended before it could be told.
    pub held: Option<bool>,
}

/// What the answer says where the open device is of a Chasm too old for what
/// was asked. The pane offers to reopen it.
pub const DEVICE_OLDER: &str = "The device was opened by an older version of Chasm";

/// Begins the line in which a device command tells an agent how it went,
/// with its exit code. A chat tells by it which commands of a script ran and
/// which lines are theirs.
pub fn device_mark(exit: u8) -> String {
    match exit {
        0 => "[device] ".to_owned(),
        code => format!("[device {code}] "),
    }
}

/// The exit code and the words of a line that [`device_mark`] begins.
pub fn device_marked(line: &str) -> Option<(u8, &str)> {
    let (exit, says) = line.strip_prefix("[device")?.split_once("] ")?;
    let exit = match exit {
        "" => 0,
        code => code.strip_prefix(' ')?.parse().ok()?,
    };
    Some((exit, says))
}

/// An element, or several that belong together, such as a list's row with
/// the texts in it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceElement {
    /// Names it in later commands, such as `e12`, for as long as it is
    /// what it is now.
    pub id: String,
    /// Such as `button`. Empty for text.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    /// The app's own name for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    /// Such as `disabled`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub state: Vec<String>,
    /// What its row says, where others on the screen are the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row: Option<String>,
    /// How many of the elements listed before it hold it.
    #[serde(default, skip_serializing_if = "is_default")]
    pub depth: u32,
    /// Left, top, width and height in points.
    pub frame: [i32; 4],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Box<DeviceSource>>,
}

impl DeviceElement {
    /// The [`state`](Self::state) of one whose place on the screen isn't
    /// known. Its frame says nothing.
    pub const UNPLACED: &str = "place-unknown";

    pub fn is_unplaced(&self) -> bool {
        self.state.iter().any(|s| s == Self::UNPLACED)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceScreen {
    /// The frontmost app's bundle ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// Width and height in points.
    pub size: [i32; 2],
    /// The on-screen keyboard covers part of it.
    #[serde(default, skip_serializing_if = "is_default")]
    pub keyboard: bool,
    pub elements: Vec<DeviceElement>,
    /// How many more there are.
    #[serde(default, skip_serializing_if = "is_default")]
    pub more: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unseen: Vec<DeviceUnseen>,
    /// Show places and identifiers when printed.
    #[serde(default, skip_serializing_if = "is_default")]
    pub detailed: bool,
}

/// An area whose content can't be read, only seen.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceUnseen {
    pub frame: [i32; 4],
    pub why: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceChanges {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<DeviceElement>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<DeviceElement>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gone: Vec<DeviceElement>,
    /// What is in another place among its like, and otherwise as it was.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub moved: Vec<DeviceMoved>,
    /// How many more are gone.
    #[serde(default, skip_serializing_if = "is_default")]
    pub more_gone: u32,
    /// How many more were added or changed.
    #[serde(default, skip_serializing_if = "is_default")]
    pub more: u32,
    /// The on-screen keyboard came or went.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keyboard: Option<bool>,
}

/// An element that was put elsewhere.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceMoved {
    pub element: DeviceElement,
    /// The text of what is before it now; `None` if it is the first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceLogs {
    pub lines: Vec<DeviceLogLine>,
    /// How many earlier ones were left out.
    #[serde(default, skip_serializing_if = "is_default")]
    pub earlier: u32,
    /// Where to read on, for `since`.
    pub next: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceLogLine {
    /// `crash`, `fault`, `error`, `info` or `debug`.
    pub level: String,
    pub process: String,
    pub message: String,
    /// How often it was logged in a row.
    pub times: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevicePicture {
    /// A PNG file.
    pub file: String,
    /// The screen in the points other commands take.
    pub size: [i32; 2],
}
