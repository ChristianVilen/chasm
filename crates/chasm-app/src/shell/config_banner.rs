//! The banner about problems in Chasm's config file, as chasmd last read
//! it. Dismissing it hides those problems; a reading with other problems
//! shows it again.

use chasm_client::View;
use chasm_config::{Diagnostic, Severity};
use chasm_protocol::AppConfig;
use gpui::{
    AnyElement, App, ClickEvent, Context, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement,
};

use super::{Shell, button, strip};
use crate::style;

impl Shell {
    /// chasmd's config as last published.
    pub(super) fn app_config(&self, cx: &App) -> Option<AppConfig> {
        match self.hub.read(cx).view(&self.workspace)? {
            (View::Workspace(view), _) => view.config.clone(),
            _ => None,
        }
    }

    /// The banner, while the config has problems not dismissed.
    pub(super) fn config_banner(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let config = self.app_config(cx)?;
        if config.diagnostics.is_empty()
            || self.config_dismissed.as_ref() == Some(&config.diagnostics)
        {
            return None;
        }
        let file = std::path::Path::new(&config.path)
            .file_name()
            .map_or_else(|| "config.yaml".into(), |n| n.to_string_lossy());
        let detail = config
            .diagnostics
            .iter()
            .map(|d| d.render(&file))
            .collect::<Vec<_>>()
            .join("\n");
        let (tone, message) = summary(&config.diagnostics, &file);
        let shown = config.diagnostics.clone();
        Some(
            strip(tone, message, Some(SharedString::from(detail)))
                .child(button("dismiss-config", "Dismiss").on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        this.config_dismissed = Some(shown.clone());
                        cx.notify();
                    },
                )))
                .into_any_element(),
        )
    }
}

/// The banner's tone and line for `diagnostics`, which aren't empty.
fn summary(diagnostics: &[Diagnostic], file: &str) -> (gpui::Rgba, String) {
    let whole_file = diagnostics
        .iter()
        .any(|d| d.severity == Severity::Error && d.key.is_none());
    let errors = diagnostics.iter().any(|d| d.severity == Severity::Error);
    if whole_file {
        (
            style::fail(),
            format!("Chasm can't read {file}, so the settings it read before stay in force."),
        )
    } else if errors {
        (
            style::fail(),
            format!("Some settings in {file} are wrong and keep their previous values."),
        )
    } else {
        (
            style::wait(),
            format!("{file} has settings Chasm doesn't know."),
        )
    }
}
