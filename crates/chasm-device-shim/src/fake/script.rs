//! What a fake device shows and does, as JSON.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use chasm_device_protocol::journal::{Crash, LogLine};
use chasm_device_protocol::{Button, Edge, FrameService, Node, Power, Screen};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Script {
    pub model: String,
    pub system: String,
    pub screen: Screen,
    /// Where the clock starts.
    pub start_ns: u64,
    pub wall_ms: u64,
    pub frames: Option<FrameService>,
    /// What each screen of the interface shows, by name.
    pub screens: BTreeMap<String, Vec<Node>>,
    /// The apps that screens are of, where it isn't `fake.app`.
    pub apps: BTreeMap<String, String>,
    /// The screens on which a menu still folds back.
    pub closing: BTreeSet<String>,
    /// The screen it starts on.
    pub start: String,
    /// While this file exists there is no interface at all, as before iOS has
    /// its home screen up.
    pub bare_while: Option<PathBuf>,
    pub rules: Vec<Rule>,
}

/// What happens when something is touched.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Rule {
    pub when: When,
    pub then: Vec<Effect>,
}

/// Elements are named by their identifier, on whatever screen they are.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum When {
    /// A finger went down on it.
    Down(String),
    /// A finger was lifted from it that went down on it.
    Tap(String),
    /// A finger that went down on it moved towards an edge of the screen
    /// and was lifted. What it was lifted from isn't tapped.
    Drag {
        on: String,
        to: Edge,
    },
    /// A finger that went down on it was lifted from another element. It is
    /// a `Drag` as well.
    Drop {
        on: String,
        onto: String,
    },
    /// It was tapped again right after. Each of the two is a `Tap` as well.
    DoubleTap(String),
    /// Two fingers on it parted, or met if not `out`.
    Pinch {
        on: String,
        out: bool,
    },
    /// A key went down, by its HID usage.
    Key(u16),
    Button(Button),
    /// The app was launched. Without a rule for it, every screen that isn't of
    /// another app is its.
    Launched(String),
    /// The link was opened, as it is recorded.
    Opened(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Effect {
    /// How long after, on the device's clock.
    #[serde(default)]
    pub after_ms: u64,
    pub what: What,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum What {
    Show(String),
    SetValue {
        of: String,
        to: String,
    },
    /// It is on the clipboard.
    Copy(String),
    Log(LogLine),
    Crash(Crash),
    Power(Power),
    /// The device is deleted.
    Gone,
    /// Whoever waits on the device's clock is held up while this file
    /// exists, or until told to stop.
    Hold(PathBuf),
    /// Like `Hold`, but deaf to being told to stop.
    Hang(PathBuf),
    /// The driver panics when next asked to wait.
    Panic,
}
