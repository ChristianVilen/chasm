//! The app's icons, from the HTML prototype, served beside `chasm-ui`'s.
//! Each is drawn in one color: an `svg()` paints it in its text color.

use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString, Svg, prelude::*, px, svg};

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
    Alarm => "alarm.svg",
    Bell => "bell.svg",
    Branch => "branch.svg",
    ChevronDown => "chevron-down.svg",
    ChevronRight => "chevron-right.svg",
    Claude => "claude.svg",
    Home => "home.svg",
    More => "more.svg",
    Pencil => "pencil.svg",
    Plus => "plus.svg",
    Search => "search.svg",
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
