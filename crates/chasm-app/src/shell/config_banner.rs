//! The banner about problems in Chasm's config file, as chasmd last read
//! it. Dismissing it hides those problems; a reading with other problems
//! shows it again, as does a reading with none followed by the same ones.

use chasm_client::View;
use chasm_config::{Diagnostic, Severity};
use chasm_protocol::AppConfig;
use gpui::{
    AnyElement, App, ClickEvent, Context, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder,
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
        if !self.config_dismissed.shows(&config.diagnostics) {
            return None;
        }
        let file = std::path::Path::new(&config.path)
            .file_name()
            .map_or_else(|| "config.yaml".into(), |n| n.to_string_lossy());
        let detail = div()
            .flex()
            .flex_col()
            .children(config.diagnostics.iter().enumerate().map(|(at, d)| {
                // A line is a click away from its file at that line.
                let problem = d.clone();
                let opens = d.line.is_some() || d.file.is_some();
                div()
                    .id(("config-problem", at))
                    .when(opens, |d| {
                        d.cursor_pointer().hover(|s| s.text_color(style::text()))
                    })
                    .child(SharedString::from(d.render(&file)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if opens {
                            this.open_config_problem(&problem, cx);
                        }
                    }))
            }))
            .into_any_element();
        let (tone, message) = summary(&config.diagnostics, &file);
        let shown = config.diagnostics.clone();
        // With only themes' files at fault, the first of those.
        let (opens, open_label) = match config.diagnostics.first() {
            Some(d) if crate::settings::theme_files_only(&config.diagnostics).is_some() => {
                let path = d.path(&config.path);
                let name = std::path::Path::new(&path).file_name();
                let name = name.map(|n| n.to_string_lossy().into_owned());
                (Some(d.clone()), format!("Open {}", name.unwrap_or(path)))
            }
            _ => (None, "Open config.yaml".to_owned()),
        };
        Some(
            strip(tone, message, Some(detail), cx)
                .children(self.diagnose_button("diagnose", cx))
                .child(button("open-config", open_label).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| match &opens {
                        Some(problem) => this.open_config_problem(problem, cx),
                        None => this.open_config(None, cx),
                    },
                )))
                .child(button("dismiss-config", "Dismiss").on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        this.config_dismissed.dismiss(shown.clone());
                        cx.notify();
                    },
                )))
                .into_any_element(),
        )
    }
}

/// The config problems whose banner was dismissed.
#[derive(Default)]
pub(super) struct Dismissed(Option<Vec<Diagnostic>>);

impl Dismissed {
    /// Whether the banner shows for a reading with `diagnostics`.
    fn shows(&self, diagnostics: &[Diagnostic]) -> bool {
        !diagnostics.is_empty() && self.0.as_deref() != Some(diagnostics)
    }

    fn dismiss(&mut self, diagnostics: Vec<Diagnostic>) {
        self.0 = Some(diagnostics);
    }

    /// Notes chasmd's reading: one with other problems, or none, ends the
    /// dismissal, so the dismissed problems coming back are shown again.
    pub(super) fn read(&mut self, diagnostics: &[Diagnostic]) {
        if self.0.as_deref() != Some(diagnostics) {
            self.0 = None;
        }
    }
}

/// The banner's tone and line for `diagnostics`, which aren't empty.
fn summary(diagnostics: &[Diagnostic], file: &str) -> (gpui::Rgba, String) {
    let whole_file = crate::settings::whole_file(diagnostics);
    let errors = diagnostics.iter().any(|d| d.severity == Severity::Error);
    if let Some(message) = crate::settings::theme_files_only(diagnostics) {
        let tone = if errors { style::fail() } else { style::wait() };
        (tone, message.to_owned())
    } else if whole_file {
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
            format!("Some settings in {file} may not apply as meant."),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typo() -> Vec<Diagnostic> {
        vec![Diagnostic {
            severity: Severity::Warning,
            line: Some(3),
            key: Some("edtior".into()),
            message: "unknown key".into(),
            file: None,
        }]
    }

    #[test]
    fn problems_back_after_a_clean_reading_show_again() {
        let mut dismissed = Dismissed::default();
        dismissed.read(&typo());
        assert!(dismissed.shows(&typo()));
        dismissed.dismiss(typo());
        assert!(!dismissed.shows(&typo()));
        dismissed.read(&[]);
        assert!(!dismissed.shows(&[]));
        dismissed.read(&typo());
        assert!(dismissed.shows(&typo()));
    }

    #[test]
    fn a_theme_files_problem_isnt_the_configs() {
        let theme = Diagnostic {
            file: Some("themes/mine.yaml".into()),
            ..Diagnostic::error(None, None, "missing colours: red")
        };
        let (_, message) = summary(std::slice::from_ref(&theme), "config.yaml");
        assert!(message.starts_with("Some theme files"), "{message}");
        let mut both = vec![theme];
        both.extend(typo());
        let (_, message) = summary(&both, "config.yaml");
        assert!(message.starts_with("Some settings"), "{message}");
    }

    #[test]
    fn problems_back_after_other_problems_show_again() {
        let mut dismissed = Dismissed::default();
        dismissed.dismiss(typo());
        dismissed.read(&typo());
        assert!(
            !dismissed.shows(&typo()),
            "the same reading stays dismissed"
        );
        let mut other = typo();
        other[0].key = Some("thme".into());
        dismissed.read(&other);
        assert!(dismissed.shows(&other));
        dismissed.read(&typo());
        assert!(dismissed.shows(&typo()));
    }
}
