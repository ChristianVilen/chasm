//! The composer's attachments as tiles of one shape (`.mtile`): an image
//! or a video's still cropped to fill, over a strip with its size, or a
//! pasted text's first lines over a foot with its length. What has no
//! picture to show stays a one-line chip, after the tiles.

use chasm_model::Attachment;
use chasm_ui::fade::{self, Hover};
use gpui::{
    AnyElement, App, Div, ObjectFit, SharedString, Stateful, Window, div, img, linear_color_stop,
    linear_gradient, prelude::*,
};

use super::{Pasted, images, video};
use crate::icons::{Icon, icon, status_icon};
use crate::style;
use crate::style::Typed as _;
use crate::style::over_picture as over;

/// A tile's size in design pixels: three by two.
pub(in crate::chat) const WIDTH: f32 = 150.;
pub(in crate::chat) const HEIGHT: f32 = 100.;
/// The height of the strip at a picture's foot.
const STRIP: f32 = 30.;
/// The height of a pasted text's foot, which its lines fade into.
const TEXT_FOOT: f32 = 40.;
/// The same for a foot with a line more, which says that the text goes as a
/// file or which terminal it is from, and for one with both.
const TEXT_FOOT_TWO: f32 = 62.;
const TEXT_FOOT_THREE: f32 = 76.;
/// The most of a pasted text's lines, and of each line, a tile shows.
const TEXT_LINES: usize = 7;
const TEXT_CHARS: usize = 80;
/// The round buttons' inset from the tile's corners.
const INSET: f32 = 6.;

/// Whether `a` is drawn as a tile rather than a one-line chip.
pub(in crate::chat) fn tiled(a: &Attachment) -> bool {
    match a {
        Attachment::Image { .. } | Attachment::Text { .. } | Attachment::File { .. } => true,
        Attachment::Video { poster, .. } => poster.is_some(),
    }
}

/// The order `list` shows in, as indices into it: the tiles as attached,
/// then the chips.
pub(in crate::chat) fn screen_order(list: &[Attachment]) -> Vec<usize> {
    let (mut tiles, chips): (Vec<usize>, Vec<usize>) =
        (0..list.len()).partition(|&ix| tiled(&list[ix]));
    tiles.extend(chips);
    tiles
}

/// A round button over a tile's corner, its glyph `ink` on `bg`.
fn round_button(
    id: (&'static str, usize),
    glyph: Icon,
    ink: gpui::Rgba,
    bg: gpui::Rgba,
    hover: gpui::Rgba,
) -> Stateful<Div> {
    div()
        .id(id)
        .size(style::r(20.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .cursor_pointer()
        .bg(bg)
        .hover(move |s| s.bg(hover))
        .child(icon(glyph, style::icon::I10).text_color(ink))
}

fn corner(left: bool, button: impl IntoElement) -> Div {
    let at = div().absolute().top(style::r(INSET));
    match left {
        true => at.left(style::r(INSET)),
        false => at.right(style::r(INSET)),
    }
    .child(button)
}

/// That a file is on its way, and how much of it is there if that shows.
#[derive(Clone, Copy)]
pub(in crate::chat) struct Busy {
    pub percent: Option<u8>,
}

/// `tile` while its file is on its way: dimmed, with a spinner and how far
/// it is in the corner opposite the button that removes it.
pub(in crate::chat) fn busy(id: usize, tile: Stateful<Div>, busy: Busy) -> Div {
    div()
        .relative()
        .flex_none()
        .child(tile.opacity(0.6))
        .child(corner(
            true,
            div()
                .debug_selector(move || format!("attachment-busy-{id}"))
                .h(style::r(20.))
                .min_w(style::r(20.))
                .flex()
                .items_center()
                .justify_center()
                .gap(style::space::S4)
                .rounded_full()
                .bg(over::scrim())
                .when(busy.percent.is_some(), |pill| {
                    pill.pl(style::space::S4).pr(style::space::S7)
                })
                .child(status_icon(
                    Icon::StatusRunning,
                    style::icon::I12,
                    over::ink(),
                ))
                .children(busy.percent.map(|percent| {
                    div()
                        .debug_selector(move || format!("attachment-percent-{id}"))
                        .ty(style::ty::MICRO)
                        .text_color(over::ink())
                        .child(SharedString::from(format!("{percent}%")))
                })),
        ))
}

/// The tile's edge, over what it shows: the accent's, thicker, when it is
/// `picked` for a key to remove.
fn edge(color: gpui::Rgba, picked: bool) -> Div {
    div()
        .absolute()
        .inset_0()
        .rounded(style::radius::R10)
        .border_1()
        .border_color(color)
        .when(picked, |ring| ring.border_2().border_color(style::accent()))
}

/// What the pencil of an image says, by its marks.
fn markup_tip(marks: Option<usize>) -> SharedString {
    match marks {
        None => "Mark up".into(),
        Some(1) => "Marked up · 1 mark".into(),
        Some(n) => format!("Marked up · {n} marks").into(),
    }
}

/// What there is of a tile's picture.
enum Picture {
    /// It is being read.
    Reading,
    /// The picture, or a glyph in place of one that can't be read.
    Shown(AnyElement),
}

/// The picture of image or video `a`, filling the tile and cropped to it.
fn picture(a: &Attachment, window: &Window, cx: &mut App) -> Picture {
    let still = match a {
        Attachment::Video { poster, .. } => poster.as_ref().map(video::poster_image),
        _ => None,
    };
    let shown = still.as_ref().unwrap_or(a);
    let frame = div()
        .size_full()
        .overflow_hidden()
        .rounded(style::radius::R10);
    let frame = match images::cover(shown, WIDTH, HEIGHT, window, cx) {
        Some(source) => frame.child(
            img(source)
                .size_full()
                .aspect_ratio(WIDTH / HEIGHT)
                .rounded(style::radius::R10)
                .object_fit(ObjectFit::Cover),
        ),
        None if images::failed(shown, cx) => frame
            .flex()
            .items_center()
            .justify_center()
            .child(icon(Icon::Image, style::r(20.)).text_color(style::faint())),
        None => return Picture::Reading,
    };
    Picture::Shown(frame.into_any_element())
}

/// How visible what tile `id` shows is: it fades in where the tile was
/// drawn empty before. The tiles go by their place, so that an attachment
/// fills the empty tile it takes the place of.
fn filling(id: usize, ready: bool, window: &mut Window, cx: &mut App) -> f32 {
    fade::filling(("attachment-slot", id), ready, window, cx)
}

/// An empty tile in the composer's own tone, for what is drawn over it.
fn empty(id: usize) -> Stateful<Div> {
    div()
        .id(("attachment", id))
        .relative()
        .flex_none()
        .w(style::r(WIDTH))
        .h(style::r(HEIGHT))
        .rounded(style::radius::R10)
        .bg(style::panel())
}

/// What an empty tile shows once it has been empty for long.
fn working(id: usize) -> Div {
    let spinner = div()
        .debug_selector(move || format!("attachment-working-{id}"))
        .child(crate::chat::ui::spinner(style::icon::I14, style::faint()));
    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .child(fade::once_slow(("attachment-slow", id), div(), spinner))
}

/// What fills a tile, `shown` as far as it has faded in.
fn filled(ground: gpui::Rgba, shown: f32) -> Div {
    div()
        .absolute()
        .inset_0()
        .rounded(style::radius::R10)
        .overflow_hidden()
        .bg(ground)
        .opacity(shown)
}

/// The tile of a file on its way in, in the place and at the size it will
/// have: empty, or with its picture if it is `made` and only waits for
/// those before it.
pub(in crate::chat) fn waiting(
    id: usize,
    made: Option<&Attachment>,
    on_remove: impl Fn(&mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    if let Some(a) =
        made.filter(|a| tiled(a) && !matches!(a, Attachment::Text { .. } | Attachment::File { .. }))
    {
        return tile(id, a, false, None, |_, _| {}, on_remove, window, cx);
    }
    filling(id, false, window, cx);
    let group: SharedString = format!("attachment-tile-{id}").into();
    let remove = theme_button(("attachment-remove", id), Icon::X, style::panel())
        .debug_selector(move || format!("attachment-remove-{id}"))
        .tooltip(|_, cx| crate::tooltip::text("Remove", cx))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            on_remove(cx)
        });
    empty(id)
        .debug_selector(move || format!("attachment-waiting-{id}"))
        .group(group.clone())
        .child(working(id))
        .child(edge(style::alpha(style::text(), 0.12), false))
        .child(Hover::probe(group.clone()))
        .child(corner(false, Hover::revealed(remove, &group)))
}

/// A round button on the theme's surface `ground`, in the theme's ink.
fn theme_button(id: (&'static str, usize), glyph: Icon, ground: gpui::Rgba) -> Stateful<Div> {
    round_button(
        id,
        glyph,
        style::text(),
        style::mix(style::text(), 0.16, ground),
        style::mix(style::text(), 0.3, ground),
    )
}

/// A composer tile for image or video `a`: what [`super::chip`] is for
/// them, with the picture filling it and its size on a strip at its foot.
#[allow(clippy::too_many_arguments)]
pub(in crate::chat) fn tile(
    id: usize,
    a: &Attachment,
    picked: bool,
    markup: Option<Option<usize>>,
    on_open: impl Fn(&mut Window, &mut App) + 'static,
    on_remove: impl Fn(&mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    let picture = match picture(a, window, cx) {
        Picture::Reading => None,
        Picture::Shown(picture) => Some(picture),
    };
    let shown = filling(id, picture.is_some(), window, cx);
    // Its shape or length, then its weight.
    let (shape, weight) = match a {
        Attachment::Image {
            width,
            height,
            bytes,
            ..
        } => (format!("{width}×{height}"), crate::fmt::bytes(*bytes)),
        Attachment::Video {
            bytes, duration_ms, ..
        } => (
            duration_ms.map(video::clock).unwrap_or_default(),
            crate::fmt::bytes(*bytes),
        ),
        Attachment::Text { .. } | Attachment::File { .. } => (String::new(), String::new()),
    };
    let name: SharedString = a.label().into();
    let group: SharedString = format!("attachment-tile-{id}").into();
    let is_video = matches!(a, Attachment::Video { .. });
    let markup = markup.filter(|_| a.is_image());
    let on_open = std::rc::Rc::new(on_open);

    let strip = div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .h(style::r(STRIP))
        .rounded_b(style::radius::R10)
        .bg(linear_gradient(
            180.,
            linear_color_stop(over::clear(), 0.),
            linear_color_stop(over::scrim(), 1.),
        ))
        .flex()
        .items_end()
        .justify_between()
        .gap(style::space::S4)
        .px(style::space::S8)
        .pb(style::space::S5)
        .ty(style::ty::MICRO)
        .text_color(over::ink())
        .child(div().min_w_0().truncate().child(SharedString::from(shape)))
        .child(
            div()
                .flex_none()
                .text_color(over::ink_soft())
                .child(SharedString::from(weight)),
        );
    let remove = round_button(
        ("attachment-remove", id),
        Icon::X,
        over::ink(),
        over::scrim(),
        over::scrim_hover(),
    )
    .debug_selector(move || format!("attachment-remove-{id}"))
    .tooltip(|_, cx| crate::tooltip::text("Remove", cx))
    .on_click(move |_, _, cx| {
        cx.stop_propagation();
        on_remove(cx)
    });
    // It shows on hover, and stays, in the accent, once the image has marks.
    let pencil = markup.map(|marks| {
        let on_pencil = on_open.clone();
        let tip = markup_tip(marks);
        let button = round_button(
            ("attachment-markup", id),
            Icon::Pencil,
            over::ink(),
            match marks {
                Some(_) => style::accent(),
                None => over::scrim(),
            },
            match marks {
                Some(_) => style::accent(),
                None => over::scrim_hover(),
            },
        )
        .debug_selector(move || format!("attachment-markup-{id}"))
        .tooltip(move |_, cx| crate::tooltip::text(tip.clone(), cx))
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_pencil(window, cx)
        });
        match marks {
            Some(_) => button,
            None => Hover::revealed(button, &group),
        }
    });
    let play = div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .size(style::r(28.))
                .rounded_full()
                .bg(over::scrim())
                .flex()
                .items_center()
                .justify_center()
                .child(icon(Icon::Play, style::icon::I12).text_color(over::ink())),
        );
    let remove = match picture {
        Some(_) => remove.opacity(shown),
        None => Hover::revealed(remove, &group),
    };
    let inside = match picture {
        Some(picture) => filled(style::panel2(), shown)
            .child(picture)
            .when(is_video, |tile| tile.child(play))
            .child(strip),
        None => working(id),
    };
    empty(id)
        .debug_selector(move || format!("attachment-{id}"))
        .group(group.clone())
        .tooltip(move |_, cx| crate::tooltip::text(name.clone(), cx))
        .when(markup.is_some() || is_video, {
            let on_open = on_open.clone();
            move |tile| {
                tile.cursor_pointer()
                    .on_click(move |_, window, cx| on_open(window, cx))
            }
        })
        .child(inside)
        .child(edge(style::alpha(style::text(), 0.12), picked))
        .child(Hover::probe(group.clone()))
        .child(corner(false, remove))
        .children(pencil.map(|pencil| corner(true, pencil)))
}

/// A composer tile for a file with no picture to show: its name over a foot
/// with its size.
pub(in crate::chat) fn file_tile(
    id: usize,
    name: String,
    bytes: u64,
    picked: bool,
    on_open: impl Fn(&mut Window, &mut App) + 'static,
    on_remove: impl Fn(&mut App) + 'static,
) -> Stateful<Div> {
    let name: SharedString = name.into();
    let tip = name.clone();
    let ground = style::panel2();
    let remove = round_button(
        ("attachment-remove", id),
        Icon::X,
        style::text(),
        style::mix(style::text(), 0.16, ground),
        style::mix(style::text(), 0.3, ground),
    )
    .debug_selector(move || format!("attachment-remove-{id}"))
    .tooltip(|_, cx| crate::tooltip::text("Remove", cx))
    .on_click(move |_, _, cx| {
        cx.stop_propagation();
        on_remove(cx)
    });
    let foot = div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .px(style::space::S8)
        .pb(style::space::S5)
        .flex()
        .items_center()
        .gap(style::space::S4)
        .ty(style::ty::MICRO)
        .text_color(style::text())
        .child(
            icon(Icon::File, style::icon::I11)
                .flex_none()
                .text_color(style::muted()),
        )
        .child(div().flex_1().min_w_0().truncate().child(name))
        .child(
            div()
                .flex_none()
                .text_color(style::muted())
                .child(SharedString::from(crate::fmt::bytes(bytes))),
        );
    div()
        .id(("attachment", id))
        .debug_selector(move || format!("attachment-{id}"))
        .relative()
        .flex_none()
        .w(style::r(WIDTH))
        .h(style::r(HEIGHT))
        .rounded(style::radius::R10)
        .bg(ground)
        .cursor_pointer()
        .tooltip(move |_, cx| crate::tooltip::text(tip.clone(), cx))
        .on_click(move |_, window, cx| on_open(window, cx))
        .child(
            div()
                .size_full()
                .pb(style::space::S8)
                .flex()
                .items_center()
                .justify_center()
                .child(icon(Icon::File, style::r(20.)).text_color(style::faint())),
        )
        .child(foot)
        .child(edge(style::edge(), picked))
        .child(corner(false, remove))
}

/// The first lines of a pasted text, each cut to what a tile can show.
fn first_lines(text: &str) -> Vec<SharedString> {
    (text.lines().take(TEXT_LINES))
        .map(|line| line.chars().take(TEXT_CHARS).collect::<String>().into())
        .collect()
}

/// A composer tile for text `a`, read as far as `pasted`: its first lines
/// in small print over a foot with its length, and the terminal it is from
/// if it is from one, on the theme's own surface. A click opens it whole;
/// the pencil, if `on_edit` is given, puts it into the message as text.
#[allow(clippy::too_many_arguments)]
pub(in crate::chat) fn text_tile(
    id: usize,
    a: &Attachment,
    by_file: bool,
    pasted: &Pasted,
    picked: bool,
    on_open: impl Fn(&mut Window, &mut App) + 'static,
    on_edit: Option<super::OnEdit>,
    on_remove: impl Fn(&mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    let ready = !matches!(pasted, Pasted::Loading);
    let shown = filling(id, ready, window, cx);
    let (bytes, lines) = match a {
        Attachment::Text { bytes, lines, .. } => (*bytes, *lines),
        _ => (0, 0),
    };
    let from = a.terminal();
    let (glyph, title) = super::text_title(a);
    let group: SharedString = format!("attachment-tile-{id}").into();
    let ground = style::panel2();
    let head = match pasted {
        Pasted::Shown(shown) => div()
            .ty(style::ty::MICRO.code())
            .text_color(style::muted())
            .children(
                (first_lines(&shown.text).into_iter())
                    .map(|line| div().whitespace_nowrap().child(line)),
            ),
        Pasted::Loading => div(),
        Pasted::Gone => div()
            .ty(style::ty::MICRO)
            .text_color(style::faint())
            .child("Its file is gone"),
    };
    let counts = div()
        .flex()
        .items_end()
        .gap(style::space::S4)
        .text_color(style::text())
        .child(
            div()
                .flex_none()
                .h(style::ty::MICRO.line)
                .flex()
                .items_center()
                .child(icon(glyph, style::icon::I11).text_color(style::muted())),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(SharedString::from(super::line_count(lines))),
        )
        .child(
            div()
                .flex_none()
                .text_color(style::muted())
                .child(SharedString::from(crate::fmt::bytes(bytes))),
        );
    let foot = div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .h(style::r(
            match usize::from(by_file) + usize::from(from.is_some()) {
                0 => TEXT_FOOT,
                1 => TEXT_FOOT_TWO,
                _ => TEXT_FOOT_THREE,
            },
        ))
        .rounded_b(style::radius::R10)
        .bg(linear_gradient(
            180.,
            linear_color_stop(style::alpha(ground, 0.), 0.),
            // Solid behind the text.
            linear_color_stop(ground, if by_file || from.is_some() { 0.4 } else { 0.55 }),
        ))
        .flex()
        .flex_col()
        .justify_end()
        .px(style::space::S8)
        .pb(style::space::S5)
        .ty(style::ty::MICRO)
        .when(from.is_some(), |foot| {
            foot.child(
                div()
                    .debug_selector(move || format!("attachment-from-{id}"))
                    .truncate()
                    .text_color(style::text())
                    .child(SharedString::from(title)),
            )
        })
        .when(by_file, |foot| {
            foot.child(
                div()
                    .debug_selector(move || format!("attachment-by-file-{id}"))
                    .text_color(style::muted())
                    .child("Goes as a file"),
            )
        })
        .child(counts);
    let mut tip = match from {
        Some(from) => format!(
            "View output of {} in {}",
            from.name,
            crate::paths::tilde(&from.dir)
        ),
        None => "View pasted text".to_owned(),
    };
    if by_file {
        tip.push_str(". Too long to send in full: the agent gets a file and an excerpt.");
    }
    let tip = SharedString::from(tip);
    let remove = theme_button(("attachment-remove", id), Icon::X, ground)
        .debug_selector(move || format!("attachment-remove-{id}"))
        .tooltip(|_, cx| crate::tooltip::text("Remove", cx))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            on_remove(cx)
        });
    let pencil = on_edit.map(|on_edit| {
        let pencil = theme_button(("attachment-edit", id), Icon::Pencil, ground)
            .debug_selector(move || format!("attachment-edit-{id}"))
            .tooltip(|_, cx| {
                let key = crate::keymap::display_key(crate::chat::composer::PASTE_AS_TEXT);
                crate::tooltip::keyed("Insert as text, or paste as text with", Some(key), cx)
            })
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                on_edit(window, cx)
            });
        corner(true, Hover::revealed(pencil, &group))
    });
    // Lines are cut inside the padding, clear of the rounded corners.
    let print = div()
        .size_full()
        .px(style::space::S8)
        .pt(style::space::S7)
        .child(div().size_full().overflow_hidden().child(head));
    let inside = match ready {
        true => filled(ground, shown).child(print).child(foot),
        false => working(id),
    };
    empty(id)
        .debug_selector(move || format!("attachment-{id}"))
        .group(group.clone())
        .overflow_hidden()
        .cursor_pointer()
        .tooltip(move |_, cx| crate::tooltip::text(tip.clone(), cx))
        .on_click(move |_, window, cx| on_open(window, cx))
        .child(inside)
        .child(edge(style::edge(), picked))
        .child(Hover::probe(group.clone()))
        .child(corner(false, remove))
        .children(pencil)
}

#[cfg(test)]
mod tests {
    use chasm_model::{Attachment, Poster};

    use super::*;

    fn image(n: u8) -> Attachment {
        Attachment::Image {
            blob: format!("{:064x}", n).parse().unwrap(),
            media_type: "image/png".into(),
            width: 4,
            height: 3,
            bytes: 10,
            name: None,
            layout: None,
            callouts: None,
        }
    }

    fn video(n: u8, still: bool) -> Attachment {
        Attachment::Video {
            path: format!("/tmp/clip{n}.mp4"),
            bytes: 10,
            duration_ms: Some(3000),
            poster: still.then(|| Poster {
                blob: format!("{:064x}", 100 + n).parse().unwrap(),
                width: 16,
                height: 9,
            }),
            origin: None,
        }
    }

    fn text(n: u8) -> Attachment {
        Attachment::Text {
            blob: format!("{:064x}", 200 + n).parse().unwrap(),
            bytes: 20_000,
            lines: 400,
            terminal: None,
        }
    }

    #[test]
    fn tiles_show_first_as_attached_and_the_chips_after() {
        let list = [
            video(0, false),
            image(1),
            text(2),
            video(3, true),
            video(4, false),
        ];
        assert_eq!(screen_order(&list), [1, 2, 3, 0, 4]);
        assert_eq!(screen_order(&[]), Vec::<usize>::new());
    }

    #[test]
    fn a_text_tile_shows_its_first_lines_cut_to_the_tile() {
        let long = "x".repeat(200);
        let text = format!("one\n{long}\n\nfour\n5\n6\n7\n8\n9");
        let lines = first_lines(&text);
        assert_eq!(lines.len(), TEXT_LINES);
        assert_eq!(lines[0].as_ref(), "one");
        assert_eq!(lines[1].chars().count(), TEXT_CHARS);
        assert_eq!(lines[2].as_ref(), "");
        assert_eq!(lines[6].as_ref(), "7");
    }
}
