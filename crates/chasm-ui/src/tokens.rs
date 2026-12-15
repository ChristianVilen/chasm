//! The app's design tokens, from the HTML prototype's dark theme: colours,
//! font families, text roles, radii, spacing, borders, row heights, icon
//! sizes and timings.
//!
//! Surfaces take values from here rather than writing literals, so the
//! prototype's CSS has one counterpart. The scales are named by their pixel
//! values (`space::S12` is 12 px), as the prototype writes them; a surface
//! picks the step its CSS rule uses. Text is styled by role instead
//! ([`ty`]), as the prototype's dozen half-pixel font sizes don't say
//! which text is alike.
//!
//! The sizes that follow the text size (type, spacing, row heights, icons
//! and the chat's column) are rems, of [`REM`] at the design's size, so
//! they scale with the window's rem. Radii and borders stay in pixels.

use gpui::{Pixels, Rems, px, rems};

const REM_PX: f32 = 16.;

/// The window's rem at the design's text size.
pub const REM: Pixels = px(REM_PX);

/// `design_px` as rems: `design_px` pixels at the design's text size,
/// scaled with the window's rem.
pub const fn r(design_px: f32) -> Rems {
    rems(design_px / REM_PX)
}

/// `length` in pixels at the design's text size, unscaled.
pub fn design_px(length: Rems) -> Pixels {
    length.to_pixels(REM)
}

/// Colours. The prototype's `:root` variables first, then the neutrals and
/// overlays its class rules repeat.
pub mod color {
    use gpui::Rgba;

    const fn rgb(hex: u32) -> Rgba {
        rgba((hex << 8) | 0xff)
    }

    const fn rgba(hex: u32) -> Rgba {
        Rgba {
            r: ((hex >> 24) & 0xff) as f32 / 255.,
            g: ((hex >> 16) & 0xff) as f32 / 255.,
            b: ((hex >> 8) & 0xff) as f32 / 255.,
            a: (hex & 0xff) as f32 / 255.,
        }
    }

    /// `color` at `alpha` (0 to 1).
    pub const fn alpha(color: Rgba, alpha: f32) -> Rgba {
        Rgba { a: alpha, ..color }
    }

    /// `a` mixed into `b` at `weight` (0 to 1), as CSS's
    /// `color-mix(in srgb, a weight, b)`: the channels are weighted by
    /// their alpha, so a transparent side adds no colour.
    pub const fn mix(a: Rgba, weight: f32, b: Rgba) -> Rgba {
        let wa = a.a * weight;
        let wb = b.a * (1. - weight);
        let alpha = wa + wb;
        if alpha == 0. {
            return Rgba {
                r: 0.,
                g: 0.,
                b: 0.,
                a: 0.,
            };
        }
        Rgba {
            r: (a.r * wa + b.r * wb) / alpha,
            g: (a.g * wa + b.g * wb) / alpha,
            b: (a.b * wa + b.b * wb) / alpha,
            a: alpha,
        }
    }

    /// The window and chat background (`--bg`).
    pub const fn bg() -> Rgba {
        rgb(0x131417)
    }
    /// The sidebar and raised panels (`--panel`).
    pub const fn panel() -> Rgba {
        rgb(0x191a1e)
    }
    /// A picker's footer and header bands, between `bg` and `panel`
    /// (`color-mix(in srgb, var(--bg) 45%, var(--panel))`).
    pub const fn panel_low() -> Rgba {
        rgb(0x16171b)
    }
    /// Menus, popovers and cards (`--panel2`).
    pub const fn panel2() -> Rgba {
        rgb(0x202227)
    }
    pub const fn hover() -> Rgba {
        rgb(0x25272d)
    }
    /// A selected row (`--sel`).
    pub const fn sel() -> Rgba {
        rgb(0x2b2e36)
    }
    /// Hairlines between regions (`--border`).
    pub const fn border() -> Rgba {
        rgb(0x2b2d33)
    }
    /// The edge of a floating surface or a bordered control (`--edge`).
    pub const fn edge() -> Rgba {
        rgb(0x3a3d46)
    }
    /// A bordered button's edge under the pointer.
    pub const fn edge_hover() -> Rgba {
        rgb(0x484c57)
    }
    /// The glow around a focused field or control (`--ring`).
    pub const fn ring() -> Rgba {
        alpha(accent(), 0.22)
    }
    /// Quiet stripes, such as a turn's left rule (`--stripe`).
    pub const fn stripe() -> Rgba {
        rgb(0x3a3d45)
    }
    pub const fn text() -> Rgba {
        rgb(0xd9dbe0)
    }
    /// Secondary text, such as an agent's reply (`--text2`).
    pub const fn text2() -> Rgba {
        rgb(0xb4b7bf)
    }
    /// Light backing for transparent diagrams.
    pub const fn image_canvas() -> Rgba {
        rgb(0xffffff)
    }
    /// Emphasised text, brighter than `text` (`--strong`).
    pub const fn strong() -> Rgba {
        rgb(0xeceef2)
    }
    /// Text inside a well, such as a tool's output (`--soft`).
    pub const fn soft() -> Rgba {
        rgb(0xb6bac3)
    }
    pub const fn muted() -> Rgba {
        rgb(0x8d919b)
    }
    /// The quietest text: placeholders, row numbers, separators. About
    /// 4.3:1 on `bg`, a step below `muted`.
    pub const fn faint() -> Rgba {
        rgb(0x767a84)
    }
    /// Running, passing, added.
    pub const fn run() -> Rgba {
        rgb(0x6fcf97)
    }
    /// Waiting on the user.
    pub const fn wait() -> Rgba {
        rgb(0xf2b155)
    }
    /// Failed, removed.
    pub const fn fail() -> Rgba {
        rgb(0xef6b73)
    }
    /// A process running away with CPU or memory: kept apart from the
    /// amber of what waits on the user.
    pub const fn hot() -> Rgba {
        rgb(0xff8a5c)
    }
    /// A merged pull request.
    pub const fn merged() -> Rgba {
        rgb(0xb48ef0)
    }
    /// A draft pull request.
    pub const fn draft() -> Rgba {
        muted()
    }
    /// Finished work.
    pub const fn done() -> Rgba {
        rgb(0xb5d86b)
    }
    pub const fn accent() -> Rgba {
        rgb(0x7aa2f7)
    }
    /// Text on an accent fill, such as a primary button's.
    pub const fn on_accent() -> Rgba {
        rgb(0x0e1014)
    }
    /// What waits on the user's answer to a question (`--ask`).
    pub const fn ask() -> Rgba {
        rgb(0xa3adff)
    }
    /// Behind tool output, code inside a card, and terminals (`--well`).
    pub const fn well() -> Rgba {
        rgb(0x0f1013)
    }
    /// Claude's mark.
    pub const fn claude() -> Rgba {
        rgb(0xd97757)
    }
    /// The text of an added line in a diff.
    pub const fn diff_added() -> Rgba {
        rgb(0xa8e0bf)
    }
    /// The text of a removed line in a diff.
    pub const fn diff_removed() -> Rgba {
        rgb(0xf0a3a8)
    }
    /// A light wash behind key caps and meters on a dark surface.
    pub const fn wash() -> Rgba {
        rgba(0xffffff12)
    }
    /// A dark wash behind a key cap on an accent fill.
    pub const fn wash_dark() -> Rgba {
        rgba(0x00000021)
    }
    /// Dims the window behind a popup.
    pub const fn popup_scrim() -> Rgba {
        rgba(0x00000052)
    }
    /// Dims the window behind a modal sheet or picker.
    pub const fn modal_scrim() -> Rgba {
        rgba(0x05060894)
    }
    /// Dims the window behind an image shown at full size, enough that the
    /// image's own detail is all that reads.
    pub const fn lightbox_scrim() -> Rgba {
        rgba(0x050608d9)
    }
    /// The dark ring and drop shadow around a floating surface.
    pub const fn shadow() -> Rgba {
        rgba(0x00000080)
    }
    /// The soft shadow along a scrolled viewport's edge, where more
    /// content lies past it; it fades out away from the edge.
    pub const fn scroll_edge() -> Rgba {
        rgba(0x00000066)
    }

    /// Highlighted code (the prototype's `.tk-*` classes).
    pub mod syntax {
        use super::rgb;
        use gpui::Rgba;

        pub const fn keyword() -> Rgba {
            rgb(0xc3a1f2)
        }
        pub const fn string() -> Rgba {
            rgb(0xa8d48e)
        }
        pub const fn number() -> Rgba {
            rgb(0xf0a774)
        }
        pub const fn ty() -> Rgba {
            rgb(0x7fcdd8)
        }
        pub const fn function() -> Rgba {
            rgb(0x8fb1f9)
        }
    }
}

/// Font families. Monospaced text comes in two families:
///
/// - [`font::mono`], the chrome's: paths, branch names, commands and
///   counts in the app's own surfaces. The first of the
///   prototype's stack that is installed, found by [`init`]; until then
///   the platform's monospaced font.
/// - [`font::code_mono`], content's: terminals, and code blocks, inline
///   code, diffs and tool output in chats. `terminal.font_family`'s
///   first installed family once the app has the config
///   (`theme::set_terminal_font`), else the chrome's.
///
/// The UI family is the system font, as the prototype's `--ui` stack
/// starts with `-apple-system`; GPUI's text style defaults to it, and
/// editors take it from `editor::platform::ui_font`. Key caps are in it
/// too: its ⌘ ⇧ ⌥ ⌃ are drawn at its letters' size, where a mono font's
/// are smaller and lighter or come from a fallback.
pub mod font {
    use std::sync::{OnceLock, RwLock};

    use gpui::{App, SharedString};

    /// The prototype's `--mono` stack, in order of preference.
    pub const MONO_STACK: &[&str] = chasm_config::TerminalFont::DEFAULT_STACK;

    static BUILT_IN: OnceLock<SharedString> = OnceLock::new();
    static CHOSEN: RwLock<Option<SharedString>> = RwLock::new(None);

    /// Picks the mono family from the installed fonts.
    pub fn init(cx: &App) {
        BUILT_IN.get_or_init(|| pick(&cx.text_system().all_font_names()));
    }

    fn pick(installed: &[String]) -> SharedString {
        MONO_STACK
            .iter()
            .find_map(|family| {
                installed
                    .iter()
                    .find(|name| name.eq_ignore_ascii_case(family))
            })
            .map_or_else(|| editor::platform::MONO.into(), |name| name.clone().into())
    }

    /// Makes `family` the code family, `None` for the chrome's; the caller
    /// redraws.
    pub(crate) fn set_code_mono(family: Option<SharedString>) {
        *CHOSEN.write().unwrap_or_else(|e| e.into_inner()) = family;
    }

    /// The platform's UI sans-serif family.
    pub fn ui_font() -> SharedString {
        editor::platform::ui_font()
    }

    /// The chrome's monospaced family: paths, names, commands and
    /// figures in the app's own surfaces.
    pub fn mono() -> SharedString {
        BUILT_IN
            .get()
            .cloned()
            .unwrap_or_else(|| editor::platform::MONO.into())
    }

    /// The monospaced family of content: terminals, code, diffs and tool
    /// output.
    pub fn code_mono() -> SharedString {
        let chosen = CHOSEN.read().unwrap_or_else(|e| e.into_inner());
        chosen.clone().unwrap_or_else(mono)
    }

    /// Figures of one width, for counts and times that change in place.
    pub fn tabular() -> gpui::FontFeatures {
        gpui::FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)]))
    }

    /// Mono text as typed: no contextual ligatures, so `==`, `->` and
    /// `!=` show the characters a command or diff holds.
    pub fn code() -> gpui::FontFeatures {
        gpui::FontFeatures(std::sync::Arc::new(vec![
            ("calt".into(), 0),
            ("liga".into(), 0),
        ]))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn picks_the_first_installed_family_of_the_stack() {
            let installed = ["JetBrains Mono NL", "Menlo", "jetbrains mono"].map(String::from);
            assert_eq!(pick(&installed), "jetbrains mono");
            assert_eq!(pick(&[]), editor::platform::MONO);
        }

        #[test]
        fn the_configured_family_is_content_s_only() {
            set_code_mono(Some("Courier New".into()));
            assert_eq!(code_mono(), "Courier New");
            assert_ne!(mono(), "Courier New");
            assert_eq!(crate::tokens::ty::CODE.family(), mono());
            assert_eq!(crate::tokens::ty::CAPTION.code().family(), "Courier New");
            set_code_mono(None);
            assert_eq!(code_mono(), mono());
        }
    }
}

/// Text roles: what a piece of text is, each a size on a line of whole
/// design pixels. Surfaces style text by role with [`Typed::ty`] rather
/// than picking a size, so similar text gets the same size everywhere and
/// mixed rows share a baseline. Weight and colour stay with the surface.
///
/// The UI roles take tabular figures, since chrome's digits are counts,
/// times and ids that line up or change in place; chat prose keeps
/// proportional ones. [`Type::mono`] is the same role in the chrome's mono
/// family and [`Type::code`] in content's ([`super::font`]), half a pixel
/// smaller, as mono runs wider and darker than the UI font
/// at a size, on the same line.
pub mod ty {
    use super::r;
    use gpui::{App, Rems, Styled, px};

    /// Which family a role's text is in.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Face {
        Ui,
        /// The chrome's mono, [`super::font::mono`].
        Mono,
        /// Content's mono, [`super::font::code_mono`].
        Code,
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct Type {
        pub size: Rems,
        pub line: Rems,
        pub tabular: bool,
        pub face: Face,
    }

    impl Type {
        const fn ui(size: f32, line: f32) -> Self {
            Self {
                size: r(size),
                line: r(line),
                tabular: true,
                face: Face::Ui,
            }
        }

        /// The size in pixels at the design's text size, for styles that
        /// take pixels and scale themselves, such as an editor's.
        pub fn design_size(self) -> gpui::Pixels {
            super::design_px(self.size)
        }

        /// The line height in pixels at the design's text size.
        pub fn design_line(self) -> gpui::Pixels {
            super::design_px(self.line)
        }

        /// The role's family.
        pub fn family(self) -> gpui::SharedString {
            match self.face {
                Face::Ui => editor::platform::ui_font(),
                Face::Mono => super::font::mono(),
                Face::Code => super::font::code_mono(),
            }
        }

        /// The role's OpenType features. Every role sets them, so text
        /// never inherits a parent's figures or ligatures.
        pub fn features(self) -> gpui::FontFeatures {
            if self.face != Face::Ui {
                super::font::code()
            } else if self.tabular {
                super::font::tabular()
            } else {
                gpui::FontFeatures::default()
            }
        }

        /// The role in the chrome's mono family, half a pixel smaller.
        pub const fn mono(self) -> Self {
            Self {
                size: Rems(self.size.0 - r(0.5).0),
                face: Face::Mono,
                ..self
            }
        }

        /// The role in content's mono family, half a pixel smaller.
        pub const fn code(self) -> Self {
            Self {
                face: Face::Code,
                ..self.mono()
            }
        }

        /// How far text of this role, in a box centred on a line beside
        /// text of `base`, moves down to share its baseline.
        pub fn drop_beside(self, base: Type, cx: &App) -> Rems {
            Rems(base.baseline(cx).0 - self.baseline(cx).0)
        }

        /// How far the role's baseline sits below the middle of its line.
        pub fn baseline(self, cx: &App) -> Rems {
            // A line centres the text's ascent and descent in it. Metrics
            // scale with the size, so at 1px they are in ems; the descent
            // may come signed as a distance down.
            let text = cx.text_system();
            let id = text.resolve_font(&self.font());
            let (ascent, descent) = (text.ascent(id, px(1.)), text.descent(id, px(1.)).abs());
            Rems(self.size.0 * f32::from(ascent - descent) / 2.)
        }

        /// How far the middle of the role's lowercase letters sits below
        /// the middle of its line: where an icon beside them centres, as
        /// a box centred on the line moved down by this.
        pub fn x_middle(self, cx: &App) -> Rems {
            let text = cx.text_system();
            let x_height = text.x_height(text.resolve_font(&self.font()), px(1.));
            Rems(self.baseline(cx).0 - self.size.0 * f32::from(x_height) / 2.)
        }

        fn font(self) -> gpui::Font {
            gpui::Font {
                features: self.features(),
                ..gpui::font(self.family())
            }
        }
    }

    /// Key caps, badges and counters in pills. Key caps keep the UI
    /// family ([`super::font`]), never [`Type::mono`].
    pub const MICRO: Type = Type::ui(10.5, 14.);
    /// What annotates something else: times, counts, paths, hints, the
    /// status bar, tooltips, section labels.
    pub const CAPTION: Type = Type::ui(11.5, 16.);
    /// Controls and compact rows: menus, buttons, tabs, pickers, tool and
    /// task rows, the chat header's details.
    pub const LABEL: Type = Type::ui(12.5, 18.);
    /// Lists to scan: sidebar sessions, palette results, fields, dialog
    /// text.
    pub const UI: Type = Type::ui(13., 20.);
    /// Reading: chat prose, the user's messages, the composer.
    pub const BODY: Type = Type {
        tabular: false,
        ..Type::ui(14., 22.)
    };
    /// The chat header's title, dialog and sheet titles.
    pub const TITLE: Type = Type::ui(15., 22.);
    /// Paths, branch names and commands in the chrome. Code, diffs and
    /// tool output take a role's [`Type::code`] instead.
    pub const CODE: Type = LABEL.mono();

    /// Styles text by its role.
    pub trait Typed: Styled + Sized {
        fn ty(self, t: Type) -> Self {
            self.text_size(t.size)
                .line_height(t.line)
                .font_family(t.family())
                .font_features(t.features())
        }
    }

    impl<T: Styled> Typed for T {}
}

/// Corner radii, the prototype's `border-radius` steps.
pub mod radius {
    use gpui::{Pixels, px};

    pub const R1: Pixels = px(1.);
    pub const R1_5: Pixels = px(1.5);
    pub const R3: Pixels = px(3.);
    pub const R4: Pixels = px(4.);
    pub const R5: Pixels = px(5.);
    pub const R6: Pixels = px(6.);
    pub const R7: Pixels = px(7.);
    pub const R8: Pixels = px(8.);
    pub const R9: Pixels = px(9.);
    pub const R10: Pixels = px(10.);
    pub const R11: Pixels = px(11.);
    pub const R12: Pixels = px(12.);
}

/// Gaps and padding, the prototype's most used `gap` and `padding` steps.
pub mod space {
    use super::r;
    use gpui::Rems;

    pub const S2: Rems = r(2.);
    pub const S4: Rems = r(4.);
    pub const S5: Rems = r(5.);
    pub const S6: Rems = r(6.);
    pub const S7: Rems = r(7.);
    pub const S8: Rems = r(8.);
    pub const S9: Rems = r(9.);
    pub const S10: Rems = r(10.);
    pub const S12: Rems = r(12.);
    pub const S14: Rems = r(14.);
    pub const S16: Rems = r(16.);
    pub const S20: Rems = r(20.);
}

/// The chat's centered column.
pub mod column {
    use super::r;
    use gpui::Rems;

    /// The widest a transcript, dock or composer gets, inside its gutters.
    pub const MAX_WIDTH: Rems = r(752.);
    /// The space on either side of the column.
    pub const GUTTER: Rems = r(24.);
}

/// Border widths.
pub mod border {
    use gpui::{Pixels, px};

    pub const HAIRLINE: Pixels = px(1.);
    /// A turn's or a quote's left rule.
    pub const RULE: Pixels = px(2.);
}

/// Row and control heights, the prototype's most used `height` steps.
pub mod height {
    use super::r;
    use gpui::Rems;

    pub const H16: Rems = r(16.);
    pub const H18: Rems = r(18.);
    pub const H20: Rems = r(20.);
    pub const H22: Rems = r(22.);
    pub const H24: Rems = r(24.);
    pub const H26: Rems = r(26.);
    pub const H28: Rems = r(28.);
    pub const H30: Rems = r(30.);
    pub const H32: Rems = r(32.);
}

/// Icon sizes, the prototype's `<svg>` widths.
pub mod icon {
    use super::r;
    use gpui::Rems;

    pub const I9: Rems = r(9.);
    pub const I10: Rems = r(10.);
    pub const I11: Rems = r(11.);
    pub const I12: Rems = r(12.);
    pub const I13: Rems = r(13.);
    pub const I14: Rems = r(14.);
    pub const I22: Rems = r(22.);
}

/// Durations of the prototype's transitions and animations.
pub mod motion {
    use std::time::Duration;

    /// Hover and opacity fades (`opacity .12s ease-out`).
    pub const FADE: Duration = Duration::from_millis(120);

    /// A spring that eases out over about [`FADE`], for a fade that may
    /// turn back halfway: critically damped, within 0.3% of its target
    /// after `FADE`.
    pub fn fade_spring() -> gpui::SpringConfig {
        let w = 8.5 / FADE.as_secs_f32();
        gpui::SpringConfig::new(w * w, 2. * w, 1.)
    }
    /// The minimap's ticks widening and lighting under the pointer
    /// (`width 150ms ease-out, background-color 150ms`).
    pub const TICK: Duration = Duration::from_millis(150);
    /// How long the pointer rests on a long chat's minimap before its list
    /// of prompts opens, and how long after leaving it closes.
    pub const RAIL_LIST_OPEN: Duration = Duration::from_millis(200);
    pub const RAIL_LIST_CLOSE: Duration = Duration::from_millis(150);
    /// A menu fading in; it closes at once.
    pub const MENU_FADE_IN: Duration = Duration::from_millis(100);
    /// One turn of a spinner (`spin .9s linear infinite`).
    pub const SPIN: Duration = Duration::from_millis(900);
    /// One breath of the streaming caret (`caret-pulse 1.2s ease-in-out`).
    pub const CARET_PULSE: Duration = Duration::from_millis(1200);
    /// One blink of a focused terminal's cursor (`term-blink 1.1s steps(1)`).
    pub const TERMINAL_BLINK: Duration = Duration::from_millis(1100);
    /// One pass of the shimmer over text being written (`shim 1.6s linear`).
    pub const SHIMMER: Duration = Duration::from_millis(1600);
    /// A follow-up draft flashing as it comes back into the composer
    /// (`restored 1.6s ease-out`).
    pub const RESTORED: Duration = Duration::from_millis(1600);
    /// A disclosure chevron turning (`transform .15s`).
    pub const CHEVRON: Duration = Duration::from_millis(150);
    /// A status glyph fading in, or into the next one
    /// (`opacity .2s ease-out`).
    pub const GLYPH: Duration = Duration::from_millis(200);
}
