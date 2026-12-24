//! The `StatusBar` topic: the programs in the user's `statusbar` folder,
//! beside the config file, and what each shows in the app's status bar.
//!
//! Each program is one [`StatusItemRow`]. It runs while a connection holds
//! the topic, and prints a line of JSON whenever its item should look
//! different; chasmd reads the line ([`chasm_model::status_bar::read`]) and
//! publishes the row again. Rows of one item replace each other on their way
//! to a client, so a slow one sees the newest.

use chasm_model::status_bar::Picture;
use serde::{Deserialize, Serialize};

/// A program in the `statusbar` folder and its item.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StatusItemRow {
    /// The program's file name, `cachy.py`, which no other item has.
    pub file: String,
    /// The program's absolute path.
    pub path: String,
    pub state: StatusItemState,
    /// The newest line of the program that could be read, as it stays while
    /// the program is started again; `None` before the first, and while the
    /// item is off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<Box<Picture>>,
    /// When the program printed `picture`, in milliseconds since the epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub printed_ms: Option<i64>,
    /// What is wrong with the newest line, for whoever writes the program:
    /// why it couldn't be read, or what was left out of `picture`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

impl StatusItemRow {
    /// What the item is called.
    pub fn name(&self) -> &str {
        item_name(&self.file)
    }
}

/// What the item of the program `file` is called: the file's name without
/// the extension.
pub fn item_name(file: &str) -> &str {
    match file.rsplit_once('.') {
        Some((name, _)) if !name.is_empty() => name,
        _ => file,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StatusItemState {
    /// Its program runs, since `since_ms`.
    Running { since_ms: i64 },
    /// Its program printed a picture and ended well, as a script does that
    /// looks something up once. The picture holds until chasmd runs it
    /// again at `again_ms`.
    Waiting { again_ms: i64 },
    /// Its program broke off or couldn't be started. chasmd starts it again at
    /// `again_ms`, waiting longer each time in a row, and at once when the
    /// file changes; without one, only then.
    Failed {
        /// One line for the user: `exited with 1: KeyError: 'cpu'`.
        error: String,
        /// The end of what it wrote to stderr.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stderr: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        again_ms: Option<i64>,
    },
    /// The config file doesn't list it for the bar, so its program doesn't
    /// run.
    Off {},
}

/// What [`Action::StatusItem`](crate::Action::StatusItem) does.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StatusItemAct {
    /// Tells its running program that the piece called `id` was clicked.
    Click { id: String },
    /// Ends its program and starts it again at once.
    Restart {},
    /// Moves its program to the trash, and takes it out of the bar.
    Remove {},
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_item_is_called_by_its_file_without_the_extension() {
        for (file, name) in [
            ("cachy.py", "cachy"),
            ("disk", "disk"),
            ("a.b.sh", "a.b"),
            (".sh", ".sh"),
        ] {
            let row = StatusItemRow {
                file: file.to_owned(),
                path: String::new(),
                state: StatusItemState::Off {},
                picture: None,
                printed_ms: None,
                warnings: Vec::new(),
            };
            assert_eq!(row.name(), name);
        }
    }
}
