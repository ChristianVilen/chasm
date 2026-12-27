//! On-demand, local diagnostics. The list may retain a previous run, but
//! the clipboard always gets a frozen safe snapshot of the current run.
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use chasm_core::channel::ChannelPaths;
use chasm_doctor::{Action, Cancellation, Finding, Report, Severity, State};
use chasm_ui::scroll_edges::{scroll_edges, shaded};
use gpui::{
    App, ClipboardItem, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    Rgba, SharedString, Stateful, Subscription, Task, Window, div, prelude::*,
};

use super::Shell;
use crate::chooser::Dismiss;
use crate::dev_control::maybe_target;
use crate::icons::{Icon, icon};
use crate::style::{self, Typed as _};
use crate::sync::SyncHub;

pub(super) struct Open {
    pub view: Entity<Page>,
    _events: Subscription,
}

enum Event {
    Edit(std::path::PathBuf, Option<u32>),
    Copied,
    Close,
}

impl Shell {
    pub(super) fn diagnose_button(
        &self,
        id: &'static str,
        cx: &Context<Self>,
    ) -> Option<Stateful<Div>> {
        self.diagnostics.is_none().then(|| {
            control(id, "Diagnose")
                .on_click(cx.listener(|this, _, window, cx| this.open_diagnostics(window, cx)))
        })
    }

    pub(super) fn open_diagnostics(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal_open() {
            return;
        }
        self.traversal = None;
        self.commit_rename(cx);
        if let Some(open) = &self.diagnostics {
            return window.focus(&open.view.focus_handle(cx), cx);
        }
        self.settings = None;
        self.history = None;
        self.archive = None;
        self.usage = None;
        let config = self.app_config(cx);
        let view = cx.new(|cx| Page::new(self.paths.clone(), self.hub.clone(), config, cx));
        let events = cx.subscribe(&view, |this, _, event: &Event, cx| match event {
            Event::Close => this.close_page(cx),
            Event::Copied => this.toast("Copied diagnostics report", None, cx),
            Event::Edit(path, line) => this.edit_diagnostic(path.clone(), *line, cx),
        });
        window.focus(&view.focus_handle(cx), cx);
        self.diagnostics = Some(Open {
            view,
            _events: events,
        });
        self.refresh_status(cx);
        cx.notify();
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Filter {
    All,
    #[default]
    Review,
    Only(Severity),
}

impl Filter {
    fn matches(self, f: &Finding) -> bool {
        match self {
            Self::All => true,
            Self::Review => f.severity >= Severity::Warning,
            Self::Only(s) => f.severity == s,
        }
    }

    fn rows(self, report: &Report) -> Vec<&Finding> {
        let mut rows: Vec<_> = report.findings.iter().filter(|f| self.matches(f)).collect();
        if self == Self::Review {
            rows.sort_by_key(|f| std::cmp::Reverse(f.severity));
        }
        rows
    }
}

struct Preview {
    partial: bool,
    text: String,
}

impl Preview {
    fn new(report: &Report) -> Self {
        Self {
            partial: report.state != State::Complete,
            text: report.safe().text(),
        }
    }
}

struct Run {
    cancel: Cancellation,
    _updates: Task<()>,
}

impl Drop for Run {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

pub(super) struct Page {
    focus: FocusHandle,
    paths: ChannelPaths,
    connection: Option<u64>,
    config: Option<chasm_protocol::AppConfig>,
    filter: Filter,
    scroll: gpui::ScrollHandle,
    expanded: HashMap<String, bool>,
    previous: Option<Report>,
    current: Report,
    run: Option<Run>,
    preview: Option<Preview>,
}

impl Focusable for Page {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl EventEmitter<Event> for Page {}

// Keep prior results until a complete run replaces them. Surface any
// additional problems immediately, including when a rerun is cancelled.
fn retain_issues(previous: &mut Report, current: &Report) {
    for issue in Filter::Review.rows(current) {
        match previous.findings.iter_mut().find(|f| f.id == issue.id) {
            Some(old) => *old = issue.clone(),
            None => previous.findings.push(issue.clone()),
        }
    }
    previous.findings.sort_by_key(|f| f.section);
}

fn count(n: usize, label: &str) -> String {
    let noun = if n == 1 {
        label.strip_suffix('s').unwrap_or(label)
    } else {
        label
    };
    format!("{n} {noun}")
}

fn starting() -> Report {
    Report {
        timestamp_ms: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64,
        state: State::Running,
        findings: vec![],
        completed: 0,
        total: 0,
    }
}

fn connection(hub: &SyncHub) -> Option<u64> {
    let state = hub.state();
    state.connected().then(|| state.connection())
}

impl Page {
    pub(super) fn set_config(
        &mut self,
        config: Option<&chasm_protocol::AppConfig>,
        cx: &mut Context<Self>,
    ) {
        let changed = match (&self.config, config) {
            (Some(old), Some(new)) => old.path != new.path || old.diagnostics != new.diagnostics,
            (None, None) => false,
            _ => true,
        };
        if changed {
            self.config = config.cloned();
            self.start(cx);
        }
    }

    fn new(
        paths: ChannelPaths,
        hub: Entity<SyncHub>,
        config: Option<chasm_protocol::AppConfig>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&hub, |this, hub, cx| {
            let ready = connection(hub.read(cx));
            if this.connection != ready {
                this.connection = ready;
                if ready.is_some() {
                    this.start(cx);
                } else {
                    cx.notify();
                }
            }
        })
        .detach();
        let mut page = Self {
            paths,
            config,
            focus: cx.focus_handle(),
            connection: connection(hub.read(cx)),
            filter: Filter::default(),
            scroll: gpui::ScrollHandle::new(),
            expanded: HashMap::new(),
            previous: None,
            current: starting(),
            run: None,
            preview: None,
        };
        page.start(cx);
        page
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        self.run = None;
        let last = std::mem::replace(&mut self.current, starting());
        if last.state == State::Complete || self.previous.is_none() && !last.findings.is_empty() {
            self.previous = Some(last);
        }
        #[cfg(test)]
        if cx.is_test() {
            cx.notify();
            return;
        }
        let paths = self.paths.clone();
        let config = self.config.clone();
        let cancel = Cancellation::default();
        let token = cancel.clone();
        let (send, receive) = async_channel::unbounded();
        if std::thread::Builder::new()
            .name("diagnostics".into())
            .spawn(move || {
                let report = chasm_doctor::run_app(paths, config.as_ref(), &token, |progress| {
                    let _ = send.try_send(progress.clone());
                });
                let _ = send.try_send(report);
            })
            .is_err()
        {
            self.current.worker_failed();
            if let Some(previous) = &mut self.previous {
                retain_issues(previous, &self.current);
            }
            cx.notify();
            return;
        }
        let updates = cx.spawn(async move |this, cx| {
            while let Ok(report) = receive.recv().await {
                if this
                    .update(cx, |page, cx| {
                        if report.state == State::Complete {
                            page.previous = None;
                        } else if let Some(previous) = &mut page.previous {
                            retain_issues(previous, &report);
                        }
                        page.current = report;
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        self.run = Some(Run {
            cancel,
            _updates: updates,
        });
        cx.notify();
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        if self.preview.take().is_none() {
            cx.emit(Event::Close);
        }
        cx.notify();
    }

    fn report_view(&self, preview: &Preview, cx: &Context<Self>) -> Div {
        div().flex().flex_col().size_full().p(style::r(20.)).gap(style::r(12.))
            .child(title(if preview.partial {"Copy partial report"} else {"Copy report"}))
            .child("Only the text below will be copied. Paths, profile names and raw errors are omitted.")
            .child(div().flex_1().min_h_0().child(shaded(div().id("report-text").size_full()
                .overflow_y_scroll().bg(style::panel()).p(style::r(12.)).ty(style::ty::CODE)
                .child(preview.text.clone()))))
            .child(div().flex().gap(style::r(8.))
                .child(control("report-dismiss", "Cancel").on_click(cx.listener(|this, _, _, cx| this.dismiss(cx))))
                .child(primary("report-copy", "Copy to clipboard").on_click(cx.listener(|this, _, _, cx| {
                    if let Some(snapshot) = this.preview.take() {
                        cx.write_to_clipboard(ClipboardItem::new_string(snapshot.text));
                        cx.emit(Event::Copied);
                        cx.notify();
                    }
                }))))
    }

    fn header(&self, cx: &Context<Self>) -> Div {
        let running = self.current.state == State::Running;
        div()
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .p(style::r(12.))
            .gap(style::r(8.))
            .border_b_1()
            .border_color(style::border())
            .child(title("Diagnostics"))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(style::muted())
                    .child(format!(
                        "{} · {} {}",
                        std::env::consts::OS,
                        self.paths.channel,
                        env!("CARGO_PKG_VERSION")
                    )),
            )
            .child(
                control("diagnostics-report", "Copy report").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.preview = Some(Preview::new(&this.current));
                        cx.notify();
                    },
                )),
            )
            .child(
                primary(
                    if running {
                        "diagnostics-cancel"
                    } else {
                        "diagnostics-run"
                    },
                    if running { "Cancel" } else { "Run again" },
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if running {
                        this.run = None;
                        this.current.state = State::Cancelled;
                        cx.notify();
                    } else {
                        this.start(cx);
                    }
                })),
            )
            .child(
                control("diagnostics-close", "Close")
                    .on_click(cx.listener(|this, _, _, cx| this.dismiss(cx))),
            )
    }

    fn summary(&self, report: &Report) -> Div {
        let current = &self.current;
        let errors = report
            .findings
            .iter()
            .filter(|f| f.severity == Severity::Error)
            .count();
        let warnings = report
            .findings
            .iter()
            .filter(|f| f.severity == Severity::Warning)
            .count();
        let offline = self.connection.is_none();
        let verdict = match current.state {
            State::Running if current.total == 0 => "Starting checks…".into(),
            State::Running => format!(
                "Checking…  {} / {} probes",
                current.completed, current.total
            ),
            State::Failed => "Could not start checks".into(),
            State::Cancelled => "Cancelled · incomplete checks".into(),

            State::Complete if errors + warnings > 0 => {
                format!(
                    "{} · {}",
                    count(errors, "problems"),
                    count(warnings, "warnings")
                )
            }
            State::Complete if offline => "Waiting for daemon".into(),
            State::Complete => "No problems or warnings".into(),
        };
        let time = chrono::DateTime::from_timestamp_millis(report.timestamp_ms as i64)
            .map(|t| {
                t.with_timezone(&chrono::Local)
                    .format("%b %d · %H:%M:%S")
                    .to_string()
            })
            .unwrap_or_default();
        let context = if self.previous.is_some() {
            "Previous results and new issues"
        } else {
            "Run started"
        };
        let tone = if offline || current.state != State::Complete {
            report
                .severity()
                .unwrap_or(Severity::Warning)
                .max(Severity::Warning)
        } else {
            report
                .severity()
                .unwrap_or(Severity::Pass)
                .max(Severity::Pass)
        };
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(style::r(4.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(style::r(8.))
                    .child(glyph(tone))
                    .relative()
                    .when(current.state == State::Complete, |d| {
                        d.children(maybe_target(|| {
                            if report
                                .findings
                                .iter()
                                .any(|f| f.check == "status" && f.severity == Severity::Error)
                            {
                                "diagnostics-offline"
                            } else if report.findings.iter().any(|f| {
                                matches!(f.check, "validation" | "daemon_validation")
                                    && f.severity >= Severity::Warning
                            }) {
                                "diagnostics-invalid"
                            } else {
                                "diagnostics-checked"
                            }
                        }))
                    })
                    .child(title(verdict)),
            )
            .child(div().text_color(style::muted()).child(format!(
                "{context} · {time}{}",
                if self.config.is_none() {
                    " · No published config. Checking the app’s local file as a fallback."
                } else if offline {
                    " · Offline or recovering. Using the last published daemon config."
                } else {
                    ""
                }
            )))
    }

    fn filters(&self, report: &Report, cx: &Context<Self>) -> Div {
        use Filter::*;
        use Severity::*;
        div()
            .flex()
            .flex_none()
            .flex_wrap()
            .gap(style::r(6.))
            .children(
                [
                    (All, "diagnostics-all", "All checks"),
                    (Review, "diagnostics-review", "to review"),
                    (Only(Error), "diagnostics-errors", "problems"),
                    (Only(Warning), "diagnostics-warnings", "warnings"),
                    (Only(Pass), "diagnostics-passed", "passed"),
                    (Only(Info), "diagnostics-info", "notes"),
                    (Only(Skipped), "diagnostics-skipped", "skipped"),
                ]
                .into_iter()
                .map(|(filter, id, label)| {
                    let n = report.findings.iter().filter(|f| filter.matches(f)).count();
                    let text = if filter == All {
                        format!("{label}  {n}")
                    } else {
                        count(n, label)
                    };
                    control(id, text)
                        .when(filter == self.filter, |d| {
                            d.bg(style::sel()).border_color(style::accent())
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.filter != filter {
                                this.scroll.set_offset(Default::default());
                                this.filter = filter;
                            }
                            cx.notify();
                        }))
                }),
            )
    }

    fn finding(&self, f: &Finding, cx: &Context<Self>) -> Div {
        let detail = !f.evidence.is_empty()
            || f.effect.is_some()
            || f.remedy.is_some()
            || f.action.is_some();
        let open = detail
            && self
                .expanded
                .get(&f.id)
                .copied()
                .unwrap_or(self.filter != Filter::All && f.severity == Severity::Error);
        let id = f.id.clone();
        let head = div()
            .id(SharedString::from(format!("finding-{id}")))
            .relative()
            .when(f.check == "channel", |d| {
                d.children(maybe_target(|| "diagnostics-channel"))
            })
            .when(f.check == "banners", |d| {
                d.children(maybe_target(|| "diagnostics-banners"))
            })
            .flex()
            .items_center()
            .gap(style::r(10.))
            .px(style::r(12.))
            .py(style::r(7.))
            .child(glyph(f.severity))
            .child(div().font_weight(FontWeight::MEDIUM).child(f.label.clone()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .ty(style::ty::CODE)
                    .text_color(style::muted())
                    .child(f.value.clone()),
            )
            .when(self.filter != Filter::All, |d| {
                d.child(div().text_color(style::faint()).child(f.section.title()))
            })
            .when(detail, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(style::hover()))
                    .child(
                        icon(
                            if open {
                                Icon::ChevronDown
                            } else {
                                Icon::ChevronRight
                            },
                            style::icon::I12,
                        )
                        .text_color(style::muted()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.expanded.insert(id.clone(), !open);
                        cx.notify();
                    }))
            });
        div()
            .flex_none()
            .border_b_1()
            .border_color(style::border())
            .child(head)
            .when(open, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(style::r(5.))
                        .pl(style::r(36.))
                        .pr(style::r(12.))
                        .pt(style::r(8.))
                        .pb(style::r(10.))
                        .children(f.effect)
                        .children(f.evidence.iter().map(|line| {
                            div()
                                .ty(style::ty::CODE)
                                .text_color(style::muted())
                                .child(line.clone())
                        }))
                        .children(f.remedy.map(|s| div().text_color(style::muted()).child(s)))
                        .children(f.action.map(|action| {
                            let line = f.line;
                            let path = f.config_path.clone();
                            let label = match action {
                                Action::OpenConfig if path.is_none() => {
                                    "Recheck config location".into()
                                }
                                Action::OpenConfig => {
                                    let file = if let Some(file) = &f.file {
                                        file
                                    } else if f.config_source
                                        == Some(chasm_doctor::ConfigSource::Daemon)
                                    {
                                        "daemon config"
                                    } else {
                                        "app config"
                                    };
                                    line.map_or_else(
                                        || format!("Open {file}"),
                                        |n| format!("Open {file} at line {n}"),
                                    )
                                }
                                Action::Retry => "Retry checks".into(),
                                Action::Recheck => "Recheck".into(),
                            };
                            div()
                                .id(SharedString::from(format!("action-{}", f.id)))
                                .flex()
                                .child(super::button("remedy", label).on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        if let Some(path) = &path {
                                            cx.emit(Event::Edit(path.clone(), line));
                                        } else {
                                            this.start(cx);
                                        }
                                    },
                                )))
                        })),
                )
            })
    }

    fn results(&self, report: &Report, cx: &Context<Self>) -> Div {
        let rows = self.filter.rows(report);
        let mut list = div().flex().flex_col().pb(style::r(16.));
        if rows.is_empty() {
            list = list.child(match self.current.state {
                State::Running => "Waiting for checks…",
                State::Cancelled => "No matching results before cancellation.",
                _ if self.filter == Filter::Review => {
                    "See All checks for values and optional notes."
                }
                _ => "No checks match this filter.",
            });
        }
        let mut section = None;
        for f in rows {
            if self.filter == Filter::All && section != Some(f.section) {
                section = Some(f.section);
                list = list.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(style::r(8.))
                        .mt(style::r(8.))
                        .bg(style::panel())
                        .p(style::r(9.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(f.section.title())
                        .child(glyph(
                            report.section_severity(f.section).unwrap_or(f.severity),
                        )),
                );
            }
            list = list.child(self.finding(f, cx));
        }
        list
    }
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(style::bg())
            .ty(style::ty::UI)
            .text_color(style::text())
            .track_focus(&self.focus)
            .key_context(crate::settings::KEY_CONTEXT)
            .on_action(cx.listener(|this, _: &Dismiss, _, cx| this.dismiss(cx)));
        if let Some(preview) = &self.preview {
            return page.child(self.report_view(preview, cx));
        }
        let report = self.previous.as_ref().unwrap_or(&self.current);
        page.child(self.header(cx)).child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .px(style::r(20.))
                .pt(style::r(16.))
                .gap(style::r(12.))
                .child(self.summary(report))
                .child(self.filters(report, cx))
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .child(
                            div()
                                .id("diagnostics-list")
                                .size_full()
                                .overflow_y_scroll()
                                .track_scroll(&self.scroll)
                                .child(self.results(report, cx)),
                        )
                        .child(scroll_edges("shell-diagnostics-edges", &self.scroll)),
                ),
        )
    }
}

fn control(id: &'static str, text: impl Into<SharedString>) -> Stateful<Div> {
    super::button(id, text)
        .relative()
        .children(maybe_target(|| id))
}

fn primary(id: &'static str, text: &'static str) -> Stateful<Div> {
    control(id, text)
        .border_color(style::accent())
        .text_color(style::accent())
        .font_weight(FontWeight::SEMIBOLD)
}

fn title(text: impl Into<SharedString>) -> Div {
    div()
        .ty(style::ty::TITLE)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(style::strong())
        .child(text.into())
}

fn glyph(severity: Severity) -> impl IntoElement {
    let (symbol, color): (_, Rgba) = match severity {
        Severity::Error => (Icon::ChecksFailing, style::fail()),
        Severity::Warning => (Icon::Alarm, style::wait()),
        Severity::Pass => (Icon::Check, style::run()),
        Severity::Info => (Icon::Info, style::accent()),
        Severity::Skipped => (Icon::Minus, style::faint()),
    };
    icon(symbol, style::icon::I12).flex_none().text_color(color)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn publication(path: &std::path::Path) -> chasm_protocol::AppConfig {
        let mut config = super::super::tests::theme_app_config(
            Default::default(),
            chasm_config::ThemeId::CatppuccinLatte,
            chasm_config::ThemeId::Default,
        );
        config.path = path.display().to_string();
        config.diagnostics.push(chasm_config::Diagnostic {
            severity: chasm_config::Severity::Error,
            line: Some(7),
            key: Some("private-key".into()),
            message: "private-message".into(),
            file: None,
        });
        config
    }

    #[gpui::test]
    fn published_config_edit_and_reload(cx: &mut gpui::TestAppContext) {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("private-daemon.yaml");
        std::fs::write(&path, "").unwrap();
        let mut config = publication(&path);
        let (shell, cx) = super::super::sidebar_view::tests::mount(cx);
        super::super::tests::apply_workspace_config(cx, 1, Some(config.clone()));
        let page = shell.update_in(cx, |shell, window, cx| {
            assert!(shell.config_banner(cx).is_some());
            shell.open_diagnostics(window, cx);
            shell.diagnostics.as_ref().unwrap().view.clone()
        });
        page.update(cx, |page, cx| {
            assert_eq!(page.config.as_ref(), Some(&config));
            cx.emit(Event::Edit(path.clone(), Some(7)));
        });
        cx.run_until_parked();
        shell.update(cx, |shell, _| {
            assert_eq!(shell.edited, [(path.clone(), Some(7))])
        });
        std::fs::remove_file(&path).unwrap();
        page.update(cx, |page, cx| {
            cx.emit(Event::Edit(path.clone(), None));
            page.current.state = State::Cancelled;
        });
        cx.run_until_parked();
        assert!(!path.exists());
        shell.update(cx, |shell, _| assert_eq!(shell.edited.len(), 1));
        config.diagnostics.clear();
        super::super::tests::apply_workspace_config(cx, 2, Some(config.clone()));
        page.update(cx, |page, _| {
            assert_eq!(page.config.as_ref(), Some(&config));
            assert_eq!(page.current.state, State::Running);
        });
        std::fs::write(&path, "").unwrap();
        shell.update_in(cx, |shell, window, cx| {
            shell.edit_diagnostic(path, None, cx);
            shell.close_page(cx);
            shell.open_diagnostics(window, cx);
        });
        cx.run_until_parked();
        shell.update(cx, |shell, _| assert_eq!(shell.edited.len(), 1));
    }

    #[gpui::test]
    fn retry_after_launch_failure_keeps_previous_results(cx: &mut gpui::TestAppContext) {
        let (shell, cx) = super::super::sidebar_view::tests::mount(cx);
        let page = shell.update_in(cx, |shell, window, cx| {
            shell.open_diagnostics(window, cx);
            shell.diagnostics.as_ref().unwrap().view.clone()
        });
        page.update(cx, |page, cx| {
            page.previous = Some(Report {
                timestamp_ms: 42,
                state: State::Complete,
                ..starting()
            });
            page.current.worker_failed();
            page.start(cx);
            assert_eq!(page.previous.as_ref().unwrap().timestamp_ms, 42);
        });
    }

    #[test]
    fn failed_launch_is_a_retryable_problem() {
        let mut report = starting();
        report.worker_failed();
        let issue = Filter::Review.rows(&report)[0];
        assert_eq!(issue.reason, Some(chasm_doctor::Reason::WorkerFailed));
        assert_eq!(issue.action, Some(Action::Retry));
        assert!(
            Preview::new(&report)
                .text
                .contains("Could not start checks")
        );
    }

    #[gpui::test]
    fn offline_editor_keeps_diagnostics_and_recovery_reruns(cx: &mut gpui::TestAppContext) {
        use chasm_client::{ConnState, Event};
        let (shell, cx) = super::super::sidebar_view::tests::mount(cx);
        let (hub, page) = shell.update_in(cx, |shell, window, cx| {
            assert!(
                shell
                    .blocked(crate::prefix::Cmd::ShowDiagnostics, cx)
                    .is_none()
            );
            shell.open_diagnostics(window, cx);
            shell.worktree = Some(chasm_protocol::WorktreeRef {
                project: chasm_protocol::ProjectId("selected".into()),
                path: "/selected".into(),
            });
            shell.test_editor = Some(crate::open_in::Planned {
                argv: vec!["/bin/vim".into()],
                terminal: true,
            });
            shell.edit("/nonexistent/config.yaml".into(), Some(3), None, cx);
            (
                shell.hub.clone(),
                shell
                    .diagnostics
                    .as_ref()
                    .expect("offline editor closed diagnostics")
                    .view
                    .clone(),
            )
        });
        page.update(cx, |page, _| {
            page.filter = Filter::All;
            page.expanded.insert("status".into(), true);
            page.current.state = State::Cancelled;
        });
        hub.update(cx, |hub, cx| {
            hub.apply_events(vec![Event::DaemonReady, Event::State(ConnState::Ready)], cx)
        });
        cx.run_until_parked();
        page.update(cx, |page, _| {
            assert_eq!(page.current.state, State::Running);
            assert!(page.filter == Filter::All && page.expanded["status"]);
            page.current.state = State::Cancelled;
        });
        hub.update(cx, |hub, cx| {
            hub.apply_events(vec![Event::State(ConnState::Disconnected)], cx)
        });
        cx.run_until_parked();
        page.update(cx, |page, _| {
            assert_eq!(page.current.state, State::Cancelled)
        });
    }

    #[test]
    fn diagnostics_preview_and_filters() {
        // The probes read process-wide configuration and PATH.
        if std::env::var_os("CHASM_TEST_PREVIEW").is_none() {
            let home = tempfile::tempdir().unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .env_clear()
                .env("HOME", home.path())
                .env("CHASM_TEST_PREVIEW", home.path())
                .env(
                    "CHASM_CHANNEL",
                    format!("test-preview-{}", std::process::id()),
                )
                .arg("diagnostics_preview_and_filters")
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
            return;
        }
        assert_eq!(
            std::env::var_os("CHASM_TEST_PREVIEW"),
            std::env::var_os("HOME")
        );
        assert!(
            std::env::var("CHASM_CHANNEL")
                .unwrap()
                .starts_with("test-preview-")
        );
        assert!(std::env::var_os("CHASM_SESSION").is_none());
        let caller = chasm_config::path_from_process().unwrap();
        std::fs::create_dir_all(caller.parent().unwrap()).unwrap();
        std::fs::write(&caller, "\nprivate-caller: true\n").unwrap();
        let mut report = chasm_doctor::run(None, &Cancellation::default(), |_| {});
        let fallback = report
            .findings
            .iter()
            .find(|f| f.check == "validation")
            .unwrap();
        assert_eq!(
            fallback.config_source,
            Some(chasm_doctor::ConfigSource::Caller)
        );
        assert_eq!(fallback.config_path.as_ref(), Some(&caller));
        assert_eq!(fallback.line, Some(2));
        let path =
            std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join("private-daemon.yaml");
        std::fs::write(&path, "private-typo: true\n").unwrap();
        let config = publication(&path);
        let paths = chasm_core::channel::ChannelPaths::new(
            chasm_core::channel::Channel::parse(&std::env::var("CHASM_CHANNEL").unwrap()).unwrap(),
            path.parent().unwrap(),
            0,
        );
        let desktop = chasm_doctor::run_app(
            paths.clone(),
            Some(&config),
            &Cancellation::default(),
            |r| {
                assert!(!Preview::new(r).text.contains("private-"));
            },
        );
        for (check, line) in [("daemon_validation", 7), ("validation", 1)] {
            let f = Filter::Review
                .rows(&desktop)
                .into_iter()
                .find(|f| f.check == check)
                .unwrap();
            assert_eq!(f.config_source, Some(chasm_doctor::ConfigSource::Daemon));
            assert_eq!(f.config_path.as_ref(), Some(&path));
            assert_eq!(f.line, Some(line));
        }
        assert!(!Preview::new(&desktop).text.contains("private-"));
        assert!(
            !serde_json::to_string(&desktop.safe())
                .unwrap()
                .contains("private-")
        );
        let mut config = publication(std::path::Path::new("relative.yaml"));
        let mut other = config.diagnostics[0].clone();
        other.message = "different".into();
        config.diagnostics.push(other);
        let id = |config: &chasm_protocol::AppConfig| {
            chasm_doctor::run_app(
                paths.clone(),
                Some(config),
                &Cancellation::default(),
                |_| {},
            )
            .findings
            .into_iter()
            .find(|f| f.value.contains("private-message"))
            .unwrap()
            .id
        };
        let original = id(&config);
        config.diagnostics.reverse();
        assert_eq!(original, id(&config));
        let relative = publication(std::path::Path::new("private-relative.yaml"));
        let unavailable =
            chasm_doctor::run_app(paths, Some(&relative), &Cancellation::default(), |_| {});
        assert!(
            !unavailable
                .findings
                .iter()
                .any(|f| f.config_source == Some(chasm_doctor::ConfigSource::Caller))
        );
        assert!(
            unavailable
                .findings
                .iter()
                .filter(|f| f.check == "daemon_validation")
                .all(|f| f.config_path.is_none())
        );
        let all = Filter::All.rows(&report);
        assert_eq!(all.len(), report.findings.len());
        assert!(all.iter().all(|f| !f.value.is_empty()));
        for section in chasm_doctor::Section::ALL {
            assert!(all.iter().any(|f| f.section == section));
        }
        let review = Filter::Review.rows(&report);
        assert!(review.iter().all(|f| f.severity >= Severity::Warning));
        assert!(
            review
                .windows(2)
                .all(|pair| pair[0].severity >= pair[1].severity)
        );

        let mut healthy = report.clone();
        healthy.findings.retain(|f| f.severity < Severity::Warning);
        report.state = State::Cancelled;
        retain_issues(&mut healthy, &report);
        assert!(
            !Filter::Review.rows(&healthy).is_empty(),
            "new failures lost after cancellation"
        );
        let first = &mut report.findings[0];
        first.id = "private-id".into();
        first.label = "private-profile".into();
        first.value = "private-secret".into();
        first.evidence.push("/private-path".into());
        for state in [State::Complete, State::Running, State::Cancelled] {
            report.state = state;
            let preview = Preview::new(&report);
            assert_eq!(preview.partial, state != State::Complete);
            assert!(!preview.text.contains("private-"));
            assert!(preview.text.contains(&report.timestamp_ms.to_string()));
        }
        report.state = State::Running;
        report.findings.clear();
        let snapshot = Preview::new(&report);
        report.state = State::Complete;
        assert!(snapshot.partial && snapshot.text.contains("Running"));
        assert!(!snapshot.text.contains("Pass"));
    }
}
