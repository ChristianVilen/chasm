//! The app's icons, from the HTML prototype, served beside `chasm-ui`'s.
//! Each is drawn in one color: an `svg()` paints it in its text color.

use std::borrow::Cow;

use gpui::{
    Animation, AnimationExt, AnyElement, AssetSource, ElementId, Result, Rgba, SharedString, Svg,
    Transformation, percentage, prelude::*, px, svg,
};

macro_rules! icons {
    ($($variant:ident => $file:literal,)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Icon {
            $($variant,)*
        }

        impl Icon {
            pub fn path(self) -> &'static str {
                match self {
                    $(Self::$variant => concat!("app/icons/", $file),)*
                }
            }
        }

        const ICONS: &[(&str, &[u8])] = &[
            $((
                concat!("app/icons/", $file),
                include_bytes!(concat!("../assets/icons/", $file)),
            ),)*
        ];
    };
}

icons! {
    Agent => "agent.svg",
    Alarm => "alarm.svg",
    Bell => "bell.svg",
    Brain => "brain.svg",
    Branch => "branch.svg",
    Check => "check.svg",
    CheckCircle => "check-circle.svg",
    ChevronDown => "chevron-down.svg",
    ChevronRight => "chevron-right.svg",
    Circle => "circle.svg",
    Claude => "claude.svg",
    Compact => "compact.svg",
    Dot => "dot.svg",
    Home => "home.svg",
    Pencil => "pencil.svg",
    Plus => "plus.svg",
    Search => "search.svg",
    Shield => "shield.svg",
    ShieldX => "shield-x.svg",
    SplitDown => "split-down.svg",
    SplitRight => "split-right.svg",
    StatusApproval => "status-approval.svg",
    StatusAsk => "status-ask.svg",
    StatusDone => "status-done.svg",
    StatusFailed => "status-failed.svg",
    StatusIdle => "status-idle.svg",
    StatusLimited => "status-limited.svg",
    StatusRunning => "status-running.svg",
    StatusStopped => "status-stopped.svg",
    Steer => "steer.svg",
    Terminal => "terminal.svg",
    Undo => "undo.svg",
    Unzoom => "unzoom.svg",
    X => "x.svg",
    Zoom => "zoom.svg",
}

/// `icon` at `size` px square.
pub fn icon(icon: Icon, size: f32) -> Svg {
    svg().path(icon.path()).flex_none().size(px(size))
}

/// An agent's status `glyph` in `color`; the running one turns, in step
/// with every other, unless the system asks for reduced motion. `id`
/// keys its animation, so it is unique among the view's spinners.
pub fn status_icon(id: impl Into<ElementId>, glyph: Icon, size: f32, color: Rgba) -> AnyElement {
    let svg = icon(glyph, size).text_color(color);
    if glyph != Icon::StatusRunning {
        return svg.into_any_element();
    }
    svg.with_animation(
        id,
        // A 14 px ring looks smooth at 30 frames a second, and redraws
        // the window half as often as at the display's rate.
        Animation::new(chasm_ui::tokens::motion::SPIN)
            .repeat_synced()
            .with_max_fps(30.),
        |svg, turn| svg.with_transformation(Transformation::rotate(percentage(turn))),
    )
    .into_any_element()
}

/// The app's icons, then `chasm-ui`'s.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match ICONS.iter().find(|(name, _)| *name == path) {
            Some((_, bytes)) => Ok(Some(Cow::Borrowed(*bytes))),
            None => chasm_ui::assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut list = chasm_ui::assets::Assets.list(path)?;
        list.extend(
            ICONS
                .iter()
                .filter(|(name, _)| name.starts_with(path))
                .map(|(name, _)| SharedString::new_static(name)),
        );
        Ok(list)
    }
}
