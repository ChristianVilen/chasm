//! Crash reports, which macOS writes to the user's own directory for the
//! apps of simulators too.
//!
//! Most reports of a simulator's processes are of its system's daemons,
//! which iOS ends when they are slow to stop. They say nothing of an app
//! and are left out: only apps and extensions have a bundle.

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::path::PathBuf;
use std::{fs, io};

use chasm_core::crash::MACOS_REPORTS_DIR;
use chasm_core::os::account_home;
use chasm_device_protocol::journal::Crash;
use serde::Deserialize;

/// Frames told of a crash. A recursion has thousands.
const MAX_FRAMES: usize = 8;

pub struct Crashes {
    udid: String,
    dir: Option<PathBuf>,
    /// The reports that were looked at or are from before.
    seen: HashSet<OsString>,
}

impl Crashes {
    pub fn new(udid: &str) -> Self {
        let mut crashes = Self {
            udid: udid.to_owned(),
            // macOS writes them there whatever `HOME` says.
            dir: account_home().map(|home| home.join(MACOS_REPORTS_DIR)),
            seen: HashSet::new(),
        };
        crashes.seen = crashes.names().collect();
        crashes
    }

    fn names(&self) -> impl Iterator<Item = OsString> + use<> {
        // The directory may come with the first report.
        let entries = self.dir.as_ref().and_then(|dir| fs::read_dir(dir).ok());
        entries
            .into_iter()
            .flatten()
            .filter_map(|entry| Some(entry.ok()?.file_name()))
            .filter(|name| name.to_str().is_some_and(|n| n.ends_with(".ips")))
    }

    /// Hands over the device's new reports.
    pub fn look(&mut self, mut found: impl FnMut(Crash)) {
        let Some(dir) = self.dir.clone() else { return };
        for name in self.names() {
            if self.seen.contains(&name) {
                continue;
            }
            let file = dir.join(&name);
            match fs::read_to_string(&file) {
                Ok(report) => match parse(&report, &self.udid) {
                    // Still being written.
                    None => continue,
                    Some(Ok(crash)) => found(Crash {
                        file: Some(file.display().to_string()),
                        ..crash
                    }),
                    Some(Err(NotOurs)) => {}
                },
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(_) => {}
            }
            self.seen.insert(name);
        }
    }
}

/// A report of another device's process, of the Mac's, or of the system's.
#[derive(Debug, PartialEq)]
struct NotOurs;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    #[serde(default)]
    proc_name: String,
    /// What it ran under, which for a simulator's process has the device's
    /// UDID. The process's path is shortened to leave out private parts.
    #[serde(default)]
    coalition_name: String,
    #[serde(default)]
    bundle_info: BundleInfo,
    #[serde(default)]
    exception: Exception,
    #[serde(default)]
    termination: Termination,
    /// What libraries said as they ended the app, by library.
    #[serde(default)]
    asi: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    faulting_thread: Option<usize>,
    #[serde(default)]
    threads: Vec<Thread>,
    /// Where an exception was thrown that nothing caught. The thread is
    /// only where the app was ended for it.
    #[serde(default)]
    last_exception_backtrace: Vec<Frame>,
    #[serde(default)]
    used_images: Vec<Image>,
}

#[derive(Default, Deserialize)]
struct Thread {
    #[serde(default)]
    frames: Vec<Frame>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Frame {
    image_index: Option<usize>,
    symbol: Option<String>,
    source_file: Option<String>,
    source_line: Option<u32>,
}

#[derive(Default, Deserialize)]
struct Image {
    #[serde(default)]
    path: String,
}

impl Image {
    /// Whether it is an app's own code or a framework it brings. The
    /// system's apps are in its runtime, and those of the Mac have a
    /// `Contents`.
    fn is_an_app_s(&self) -> bool {
        (self.path.contains(".app/") || self.path.contains(".appex/"))
            && !self.path.contains("/RuntimeRoot/")
            && !self.path.contains(".app/Contents/")
    }
}

impl Frame {
    fn told(&self) -> Option<String> {
        // Of what the compiler made there is no file.
        let file = (self.source_file.as_deref()).filter(|f| !f.starts_with('<'));
        let at = file.map(|file| match self.source_line {
            Some(line @ 1..) => format!("{file}:{line}"),
            _ => file.to_owned(),
        });
        match (self.symbol.as_deref().filter(|s| !s.is_empty()), at) {
            (Some(symbol), Some(at)) => Some(format!("{symbol} ({at})")),
            (symbol, at) => symbol.map(str::to_owned).or(at),
        }
    }
}

impl Report {
    /// The app's own code that was running, innermost first.
    fn frames(&self) -> Vec<String> {
        let own = |frame: &&Frame| {
            let image = frame.image_index.and_then(|i| self.used_images.get(i));
            image.is_some_and(Image::is_an_app_s)
        };
        let of = |frames: &[Frame]| -> Vec<String> {
            let told = frames.iter().filter(own).filter_map(Frame::told);
            told.take(MAX_FRAMES).collect()
        };
        let thrown = of(&self.last_exception_backtrace);
        if !thrown.is_empty() {
            return thrown;
        }
        let thread = self.faulting_thread.and_then(|t| self.threads.get(t));
        thread.map_or(Vec::new(), |t| of(&t.frames))
    }

    /// The most telling of what libraries said, such as the message of a
    /// `fatalError`.
    fn last_words(&self) -> Option<&str> {
        let said = (self.asi.values())
            .filter_map(|v| v.as_array())
            .flatten()
            .filter_map(|v| v.as_str())
            .filter_map(|text| text.lines().map(str::trim).find(|l| !l.is_empty()));
        said.max_by_key(|text| *text != "abort() called")
    }
}

#[derive(Default, Deserialize)]
struct BundleInfo {
    #[serde(default, rename = "CFBundleIdentifier")]
    identifier: Option<String>,
}

#[derive(Default, Deserialize)]
struct Exception {
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default)]
    signal: String,
}

#[derive(Default, Deserialize)]
struct Termination {
    #[serde(default)]
    indicator: String,
}

/// Reads a report: a line about it and then the report itself, both JSON.
/// `None` if it isn't whole.
fn parse(text: &str, udid: &str) -> Option<Result<Crash, NotOurs>> {
    let (_, body) = text.split_once('\n')?;
    let report: Report = serde_json::from_str(body).ok()?;
    if !report.coalition_name.ends_with(udid) || report.bundle_info.identifier.is_none() {
        return Some(Err(NotOurs));
    }
    let what = [&report.exception.kind, &report.exception.signal];
    let what: Vec<_> = what.into_iter().filter(|w| !w.is_empty()).collect();
    let mut reason = match what[..] {
        [kind, signal] => format!("{kind} ({signal})"),
        [one] => one.clone(),
        _ => "crashed".to_owned(),
    };
    let indicator = Some(report.termination.indicator.as_str());
    let why = (report.last_words()).or(indicator.filter(|i| !i.is_empty()));
    if let Some(why) = why {
        reason = format!("{reason}: {why}");
    }
    let frames = report.frames();
    Some(Ok(Crash {
        process: report.proc_name,
        bundle: report.bundle_info.identifier,
        reason,
        frames,
        file: None,
        report: text.to_owned(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_whole_reports_of_the_device_are_taken() {
        let body = r#"{"procName":"App","coalitionName":"com.apple.CoreSimulator.SimDevice.UD-1",
            "exception":{"type":"EXC_BREAKPOINT","signal":"SIGTRAP"},
            "bundleInfo":{"CFBundleIdentifier":"com.example.App"},
            "termination":{"indicator":"Trace/BPT trap: 5"},"threads":[]}"#;
        let report = format!("{{\"app_name\":\"App\"}}\n{body}");
        let crash = parse(&report, "UD-1").unwrap().unwrap();
        assert_eq!(crash.process, "App");
        assert_eq!(crash.reason, "EXC_BREAKPOINT (SIGTRAP): Trace/BPT trap: 5");
        assert_eq!(crash.bundle.as_deref(), Some("com.example.App"));
        assert_eq!(parse(&report, "UD-2"), Some(Err(NotOurs)));
        let daemon = report.replace("CFBundleIdentifier", "CFBundleVersion");
        assert_eq!(parse(&daemon, "UD-1"), Some(Err(NotOurs)));
        assert_eq!(parse(&report[..60], "UD-1"), None);
        assert_eq!(parse("", "UD-1"), None);
    }

    #[test]
    fn a_crash_tells_where_in_the_app_s_own_code_it_was() {
        let body = serde_json::json!({
            "procName": "App", "coalitionName": "UD-1",
            "exception": {"type": "EXC_BREAKPOINT", "signal": "SIGTRAP"},
            "bundleInfo": {"CFBundleIdentifier": "com.example.App"},
            "termination": {"indicator": "Trace/BPT trap: 5"},
            "asi": {
                "libsystem_c.dylib": ["abort() called"],
                "libswiftCore.dylib": ["App/Cart.swift:31: Fatal error: no price\n"],
            },
            "faultingThread": 1,
            "usedImages": [
                {"path": "/Volumes/*/RuntimeRoot/usr/lib/swift/libswiftCore.dylib"},
                {"path": "/private/tmp/*/App.app/App.debug.dylib"},
                {"path": "/Volumes/*/RuntimeRoot/Applications/Preferences.app/Preferences"},
            ],
            "threads": [{"frames": [{"imageIndex": 1, "symbol": "idle"}]}, {"frames": [
                {"imageIndex": 0, "symbol": "_assertionFailure"},
                {"imageIndex": 1, "symbol": "Cart.add(_:)", "sourceFile": "Cart.swift",
                 "sourceLine": 31},
                {"imageIndex": 2, "symbol": "of the system"},
                {"imageIndex": 1, "symbol": "closure #1 in ItemRow.body.getter",
                 "sourceFile": "<compiler-generated>", "sourceLine": 0},
                {"imageIndex": 1, "imageOffset": 12},
            ]}],
        });
        let read =
            |body: &serde_json::Value| parse(&format!("{{}}\n{body}"), "UD-1").unwrap().unwrap();
        let crash = read(&body);
        assert_eq!(
            crash.reason,
            "EXC_BREAKPOINT (SIGTRAP): App/Cart.swift:31: Fatal error: no price"
        );
        let own = [
            "Cart.add(_:) (Cart.swift:31)",
            "closure #1 in ItemRow.body.getter",
        ];
        assert_eq!(crash.frames, own);

        // Where it was thrown counts, not where the app was ended for it.
        let mut thrown = body;
        thrown["lastExceptionBacktrace"] = serde_json::json!([
            {"imageIndex": 0, "symbol": "objc_exception_throw"},
            {"imageIndex": 1, "symbol": "Cart.pay()", "sourceFile": "Cart.swift", "sourceLine": 7},
        ]);
        assert_eq!(read(&thrown).frames, ["Cart.pay() (Cart.swift:7)"]);
    }
}
