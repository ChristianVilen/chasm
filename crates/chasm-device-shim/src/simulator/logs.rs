//! What the device's apps log.

use chasm_device_protocol::journal::{LogLevel, LogLine};
use chasm_device_protocol::shown_link;
use serde::Deserialize;

/// Lines of apps that were installed, without what the system's own
/// libraries say in them. Those complain in every app, except where they
/// tell a developer of a mistake. What Foundation says is kept, since it
/// tells of the exceptions that end an app.
///
/// Of the networking only the line that ends a failed request, which comes
/// once: many others are errors too, also where a request then succeeds.
const PREDICATE: &str = "processImagePath CONTAINS '/Containers/Bundle/Application/' \
     AND (subsystem == 'com.apple.runtime-issues' \
     OR (subsystem == 'com.apple.CFNetwork' AND messageType == error \
     AND eventMessage CONTAINS ' finished with error [') \
     OR (subsystem == 'com.apple.WebKit' AND messageType == error \
     AND eventMessage CONTAINS 'WebPageProxy::didFail') \
     OR (NOT subsystem BEGINSWITH 'com.apple.' \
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
/// has about itself, and for a request that didn't fail for good.
fn parse(line: &str) -> Option<LogLine> {
    let line: Line = serde_json::from_str(line).ok()?;
    if line.event_type != "logEvent" {
        return None;
    }
    let subsystem = line.subsystem.unwrap_or_default();
    let message = match subsystem.as_str() {
        "com.apple.CFNetwork" => failed_request(&line.event_message)?,
        "com.apple.WebKit" => failed_page(&line.event_message)?,
        _ => line.event_message,
    };
    let process = line.process_image_path.rsplit('/').next();
    Some(LogLine {
        level: match line.message_type.as_deref() {
            Some("Debug") => LogLevel::Debug,
            Some("Error") => LogLevel::Error,
            Some("Fault") => LogLevel::Fault,
            _ => LogLevel::Info,
        },
        process: process.unwrap_or_default().to_owned(),
        subsystem,
        category: line.category.unwrap_or_default(),
        message,
    })
}

/// What `Task <..>.<1> finished with error [-1004] Error Domain=.. Code=..
/// UserInfo={..}` tells. The words are the same each time, so that a
/// request that is tried again and again counts as one error.
fn failed_request(message: &str) -> Option<String> {
    let (_, error) = message.split_once(" finished with error [")?;
    let code = error.split(']').next()?.parse().ok()?;
    let domain = value(error, "Error Domain=")?;
    let refused = value(error, "_kCFStreamErrorCodeKey=") == Some("61");
    let why = reason(domain, code, refused)?;
    // It is there twice, under two keys, and the second may be cut.
    let url = error.split_once("NSErrorFailingURL");
    let Some((_, url)) = url.and_then(|(_, rest)| rest.split_once('=')) else {
        return Some(why);
    };
    if url.starts_with("<private>") {
        return Some(format!(
            "{why} (iOS hides the address in an ephemeral session)"
        ));
    }
    Some(match address(url) {
        Some(address) => format!("{why}: {address}"),
        None => why,
    })
}

/// What `WebPageProxy::didFailProvisionalLoadForFrame: .., domain=..,
/// code=.., ..` tells, which has no address.
fn failed_page(message: &str) -> Option<String> {
    let is_page = value(message, "isMainFrame=") == Some("1");
    if !is_page || message.contains("willInternallyHandleFailure=1") {
        return None;
    }
    let domain = value(message, "domain=").filter(|d| *d == URL_ERROR)?;
    let code = value(message, "code=")?.parse().ok()?;
    let why = reason(domain, code, false)?;
    Some(format!("A page in a web view didn't load: {why}"))
}

/// The word after `key`.
fn value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let (_, rest) = text.split_once(key)?;
    rest.split([' ', ',', '}']).next()
}

const URL_ERROR: &str = "NSURLErrorDomain";

/// In a developer's words. `None` if the app cancelled it.
fn reason(domain: &str, code: i64, refused: bool) -> Option<String> {
    let why = match (domain, code) {
        (URL_ERROR, -999) => return None,
        (URL_ERROR, -1001) => "Request timed out",
        (URL_ERROR, -1003 | -1006) => "Server not found",
        (URL_ERROR, -1004) if refused => "Connection refused",
        (URL_ERROR, -1004) => "Can't connect to the server",
        (URL_ERROR, -1005) => "Connection lost",
        (URL_ERROR, -1009) => "No network connection",
        (URL_ERROR, -1022) => "Blocked by App Transport Security, which wants https",
        (URL_ERROR, -1200) => "No secure connection to the server",
        (URL_ERROR, -1201 | -1204) => "Server's certificate expired or isn't valid yet",
        (URL_ERROR, -1202 | -1203) => "Server's certificate isn't trusted",
        _ => return Some(format!("Request failed ({domain} {code})")),
    };
    Some(why.to_owned())
}

/// The address `text` begins with, without what may be a secret: user,
/// password, query and fragment. The system cuts long messages, which may
/// end anywhere in it, and elsewhere the next time: a path that was cut is
/// left out, so that the same failure has the same words.
fn address(text: &str) -> Option<String> {
    let end = text.find(|c: char| c.is_whitespace() || matches!(c, '}' | '<'));
    let cut = end.is_none_or(|end| text[end..].starts_with('<'));
    let url = &text[..end.unwrap_or(text.len())];
    let url = url.strip_suffix(',').unwrap_or(url);
    let (scheme, rest) = url.split_once("://")?;
    if cut && !rest.contains(['/', '?', '#']) {
        // What is there may be a user and half a password.
        return None;
    }
    let shown = shown_link(url);
    if cut && !rest.contains(['?', '#']) {
        let (_, rest) = shown.split_once("://")?;
        let host = rest.split('/').next()?;
        return Some(format!("{scheme}://{host}/…"));
    }
    Some(shown)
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

    #[test]
    fn an_address_that_was_cut_shows_no_secret() {
        let cases = [
            ("https://ada:hunt", None),
            ("https://ada:hunt<…>", None),
            ("https://ada:pw@a.b/lo", Some("https://a.b/…")),
            ("https://a.b/lo<…>", Some("https://a.b/…")),
            ("https://a.b/x?to", Some("https://a.b/x")),
            ("https://a.b/x,y, Other=1}", Some("https://a.b/x,y")),
            (
                "https://[2001:db8::1]:80/x#at}",
                Some("https://[2001:db8::1]:80/x"),
            ),
            ("data:text/plain,secret}", None),
            ("quay://ada:pw@in/x?to=1}", Some("quay://in/x")),
        ];
        for (text, shown) in cases {
            assert_eq!(address(text).as_deref(), shown, "{text}");
        }
    }
}
