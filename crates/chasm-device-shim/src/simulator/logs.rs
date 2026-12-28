//! What the device's apps log.

use chasm_device_protocol::journal::{LogLevel, LogLine};
use serde::Deserialize;

/// Lines of apps that were installed, without what the system's own
/// libraries say in them. Those complain in every app, except where they
/// tell a developer of a mistake. What Foundation says is kept, since it
/// tells of the exceptions that end an app.
const PREDICATE: &str = "processImagePath CONTAINS '/Containers/Bundle/Application/' \
     AND (subsystem == 'com.apple.runtime-issues' OR (NOT subsystem BEGINSWITH 'com.apple.' \
     AND (senderImagePath CONTAINS '/Containers/Bundle/Application/' \
     OR senderImagePath ENDSWITH '/Foundation' OR senderImagePath ENDSWITH '/CoreFoundation')))";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Line {
    #[serde(default)]
    event_type: String,
    event_message: String,
    #[serde(default)]
    message_type: Option<String>,
    #[serde(default)]
    process_image_path: String,
    #[serde(default)]
    subsystem: Option<String>,
    #[serde(default)]
    category: Option<String>,
}

/// Reads one line of `log stream --style ndjson`. `None` for the lines it
/// has about itself.
fn parse(line: &str) -> Option<LogLine> {
    let line: Line = serde_json::from_str(line).ok()?;
    if line.event_type != "logEvent" {
        return None;
    }
    let process = line.process_image_path.rsplit('/').next();
    Some(LogLine {
        level: match line.message_type.as_deref() {
            Some("Debug") => LogLevel::Debug,
            Some("Error") => LogLevel::Error,
            Some("Fault") => LogLevel::Fault,
            _ => LogLevel::Info,
        },
        process: process.unwrap_or_default().to_owned(),
        subsystem: line.subsystem.unwrap_or_default(),
        category: line.category.unwrap_or_default(),
        message: line.event_message,
    })
}

#[cfg(target_os = "macos")]
pub use stream::run;

#[cfg(target_os = "macos")]
mod stream {
    use std::io::{BufRead, BufReader};
    use std::sync::Arc;
    use std::time::Duration;

    use super::super::device::Inner;
    use super::super::{supervise, tethered};
    use super::{PREDICATE, parse};
    use crate::clock::lock;

    /// Between attempts to read the log, and looks for a device that is on.
    const RETRY: Duration = Duration::from_secs(2);

    /// Follows the log whenever the device is on.
    pub fn run(device: &Arc<Inner>) {
        while !device.halt.is_set() {
            if lock(&device.status).is_on() {
                let why = match follow(device) {
                    Ok(()) => "the log ended".to_owned(),
                    Err(e) => format!("the log can't be read: {e}"),
                };
                set(device, Some(why));
            }
            device.halt.wait(RETRY);
        }
    }

    fn set(device: &Inner, missing: Option<String>) {
        lock(&device.status).no_logs = missing;
        supervise::publish(device);
    }

    fn follow(device: &Inner) -> std::io::Result<()> {
        let mut command = vec!["/usr/bin/xcrun", "simctl"];
        let set_dir = device.set.as_ref().map(|set| set.to_string_lossy());
        if let Some(dir) = &set_dir {
            command.extend(["--set", dir]);
        }
        command.extend(["spawn", device.sim.udid(), "log", "stream"]);
        command.extend(["--style", "ndjson", "--level", "info"]);
        command.extend(["--predicate", PREDICATE]);
        let (tether, _process, output) = tethered::spawn(&command)?;
        let _held = Held(device);
        *lock(&device.log_reader) = Some(tether);
        // It may have been told to stop just before that.
        if device.halt.is_set() {
            return Ok(());
        }
        set(device, None);
        let host = device.host.get().expect("set before this");
        let mut output = BufReader::new(output);
        let mut line = Vec::new();
        while !device.halt.is_set() && output.read_until(b'\n', &mut line)? > 0 {
            if let Some(line) = parse(&String::from_utf8_lossy(&line)) {
                host.log(line);
            }
            line.clear();
        }
        Ok(())
    }

    /// Lets go of the reader when dropped, which must be before it is waited
    /// for.
    struct Held<'a>(&'a Inner);

    impl Drop for Held<'_> {
        fn drop(&mut self) {
            lock(&self.0.log_reader).take();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_say_who_logged_what() {
        let line = r#"{"traceID":1,"eventMessage":"it broke","eventType":"logEvent",
            "subsystem":"dev.app","category":"net","messageType":"Error",
            "processImagePath":"\/x\/App.app\/App"}"#;
        assert_eq!(
            parse(line),
            Some(LogLine {
                level: LogLevel::Error,
                process: "App".into(),
                subsystem: "dev.app".into(),
                category: "net".into(),
                message: "it broke".into(),
            })
        );
        assert_eq!(parse("Filtering the log data using ..."), None);
        assert_eq!(parse(r#"{"count":3,"finished":1}"#), None);
    }
}
