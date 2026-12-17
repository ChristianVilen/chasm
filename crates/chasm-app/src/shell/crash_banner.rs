//! The banner about crash reports written since the user last saw one:
//! panics of any of Chasm's binaries on this channel (chasm_core::crash).
//! Showing the report or dismissing the banner marks it and every older
//! report seen; a report that arrives later is shown at the next launch.

use std::path::PathBuf;

use chasm_core::crash::{self, Report};
use gpui::{
    AnyElement, ClickEvent, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div,
};

use super::{Shell, button, strip};
use crate::style;

/// The newest unseen report, read once at startup.
pub(super) struct CrashNotice {
    dir: PathBuf,
    report: Report,
    /// How many reports are unseen.
    count: usize,
    first_line: String,
}

impl CrashNotice {
    /// The notice for the unseen reports in `dir`, if any.
    pub(super) fn scan(dir: PathBuf) -> Option<Self> {
        let unseen = crash::unseen(&dir);
        let report = unseen.first()?.clone();
        Some(Self {
            first_line: report.first_line(),
            count: unseen.len(),
            report,
            dir,
        })
    }

    fn mark_seen(&self) {
        if let Err(e) = crash::mark_seen(&self.dir, &self.report) {
            eprintln!("chasm-app: cannot mark crash reports seen: {e}");
        }
    }
}

impl Shell {
    /// The banner, while there is an unseen crash report. It stands apart
    /// from [`Shell::banner`], so the connection's state, which a crashing
    /// chasmd can hold, still shows under it.
    pub(super) fn crash_banner(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let notice = self.crash.as_ref()?;
        let mut message = format!("{} crashed last time.", notice.report.binary);
        if notice.count > 1 {
            message = format!(
                "{message} {} crash logs since you last looked.",
                notice.count
            );
        }
        #[cfg(target_os = "macos")]
        let detail = format!(
            "{}\nCrashes that aren't panics are in ~/{}; `chasm ctl crashes` lists both.",
            notice.first_line,
            crash::MACOS_REPORTS_DIR
        );
        #[cfg(not(target_os = "macos"))]
        let detail = notice.first_line.clone();
        let strip = strip(
            style::fail(),
            message,
            Some(SharedString::from(detail).into_any_element()),
            cx,
        )
        .child(
            button("show-crash-log", "Show crash log").on_click(cx.listener(
                |this, _: &ClickEvent, _, cx| {
                    if let Some(notice) = this.crash.take() {
                        notice.mark_seen();
                        crate::shell::reveal(&notice.report.path, cx);
                    }
                    cx.notify();
                },
            )),
        )
        .children(self.diagnose_button("crash-diagnose", cx))
        .child(button("dismiss-crash", "Dismiss").on_click(cx.listener(
            |this, _: &ClickEvent, _, cx| {
                if let Some(notice) = this.crash.take() {
                    notice.mark_seen();
                }
                cx.notify();
            },
        )));
        // Its own id, as the connection's strip may show beside it.
        Some(
            div()
                .id("crash-banner")
                .flex_none()
                .child(strip)
                .into_any_element(),
        )
    }
}
