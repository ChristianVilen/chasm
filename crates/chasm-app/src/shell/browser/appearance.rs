//! Whether pages see light or dark, by `prefers-color-scheme` and their
//! `color-scheme`: as the operating system is, whatever Chasm's theme, or
//! one of them always. One choice for every pane, kept under the
//! `browser_appearance` key of the `Workspace` topic's `display` blob.

use super::*;
use crate::chat::ui;
use crate::display_blob;
use chasm_ui::menu::{MenuItem, MenuTrigger as _, anchored_menu, menu_panel};
use chasm_ui::theme;

const KEY: &str = "browser_appearance";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::shell) enum PageAppearance {
    /// As the operating system is.
    #[default]
    Auto,
    Light,
    Dark,
}

impl gpui::Global for PageAppearance {}

impl PageAppearance {
    const ALL: [Self; 3] = [Self::Auto, Self::Light, Self::Dark];

    /// The choice in force.
    pub(super) fn get(cx: &App) -> Self {
        cx.try_global::<Self>().copied().unwrap_or_default()
    }

    /// The choice kept in a `display` blob; [`Self::Auto`] when it has none
    /// or isn't readable.
    pub(in crate::shell) fn parse(blob: Option<&str>) -> Self {
        match display_blob::text(blob, KEY).as_deref() {
            Some("light") => Self::Light,
            Some("dark") => Self::Dark,
            _ => Self::Auto,
        }
    }

    /// `blob` with this choice in it, no key for [`Self::Auto`], and the
    /// rest kept; `None` if `blob` isn't a JSON object, which it would lose.
    pub(in crate::shell) fn patch(self, blob: Option<&str>) -> Option<String> {
        let kept = match self {
            Self::Auto => None,
            Self::Light => Some("light"),
            Self::Dark => Some("dark"),
        };
        display_blob::with(blob, KEY, kept.map(Into::into))
    }

    /// Whether pages are dark by it now.
    pub(super) fn dark(self, cx: &App) -> bool {
        match self {
            Self::Auto => theme::system_dark(cx),
            Self::Light => false,
            Self::Dark => true,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::Auto => Icon::Contrast,
            Self::Light => Icon::Sun,
            Self::Dark => Icon::Moon,
        }
    }
}

impl Browser {
    /// Has the page follow the choice in force and the system's setting
    /// from now on.
    pub(super) fn follow_appearance(&mut self, cx: &mut Context<Self>) {
        cx.observe_global::<PageAppearance>(|b, cx| {
            b.apply_appearance(cx);
            // The toolbar shows the choice.
            cx.notify();
        })
        .detach();
        cx.observe_global::<theme::Theme>(Self::apply_appearance)
            .detach();
        self.apply_appearance(cx);
    }

    fn apply_appearance(&mut self, cx: &mut Context<Self>) {
        self.dark = PageAppearance::get(cx).dark(cx);
        self.host.set_dark(self.dark);
    }

    fn show_appearance_menu(&mut self, open: bool, cx: &mut Context<Self>) {
        self.appearance_menu = open;
        cx.notify();
    }

    /// The choice's button, and its menu while open.
    pub(super) fn appearance_button(&self, cx: &Context<Self>) -> Div {
        let chosen = PageAppearance::get(cx);
        let owner = (cx.entity_id(), "browser-appearance-menu");
        let this = cx.entity().downgrade();
        let menu = self.appearance_menu.then(|| {
            let items = PageAppearance::ALL
                .map(|choice| MenuItem::action(choice.label(), choice).checked(choice == chosen));
            let (picked, dismissed) = (this.clone(), this.clone());
            let panel = menu_panel(
                &items,
                move |choice: PageAppearance, _, cx| {
                    picked
                        .update(cx, |b, cx| b.show_appearance_menu(false, cx))
                        .ok();
                    if choice != PageAppearance::get(cx) {
                        cx.set_global(choice);
                    }
                },
                move |_, cx| {
                    dismissed
                        .update(cx, |b, cx| b.show_appearance_menu(false, cx))
                        .ok();
                },
            )
            .owner(owner);
            anchored_menu(panel)
                .id("browser-appearance-menu")
                .anchor(gpui::Anchor::TopLeft)
                .offset_y(style::r(4.))
        });
        div()
            .relative()
            .flex_none()
            .child(
                ui::icon_button("browser-appearance", chosen.icon(), true)
                    .when(self.appearance_menu, |button| button.bg(style::hover()))
                    .tooltip_beside(move |_, cx| {
                        crate::tooltip::text(format!("Appearance: {}", chosen.label()), cx)
                    })
                    .on_menu_click(owner, move |_, _, cx| {
                        this.update(cx, |b, cx| b.show_appearance_menu(true, cx))
                            .ok();
                    }),
            )
            .children(menu)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_choice_round_trips_beside_the_rest_of_the_blob() {
        let other = r#"{"text_size_offset":2}"#;
        for choice in PageAppearance::ALL {
            let blob = choice.patch(Some(other)).unwrap();
            assert_eq!(PageAppearance::parse(Some(&blob)), choice);
            assert_eq!(crate::text_size::parse(Some(&blob)), 2);
            // Auto is no key at all.
            let auto = PageAppearance::Auto.patch(Some(&blob)).unwrap();
            assert_eq!(auto, other);
        }
    }

    #[test]
    fn leaves_what_it_cant_read() {
        for blob in [
            None,
            Some("not json"),
            Some(r#"{"browser_appearance":1}"#),
            Some(r#"{"browser_appearance":"sepia"}"#),
        ] {
            assert_eq!(PageAppearance::parse(blob), PageAppearance::Auto);
        }
        assert_eq!(PageAppearance::Dark.patch(Some("[1]")), None);
    }
}
