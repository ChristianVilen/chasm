//! The SVGs in a picture, made into images away from the main thread.
//!
//! A program can print any SVG, so nothing here trusts one: it opens no
//! file, and one that would take long to draw is refused, first by what
//! its text multiplies to and then by how much there is to paint.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use gpui::{RenderImage, Rgba};
use resvg::{
    tiny_skia,
    usvg::{self, fontdb, roxmltree},
};

use crate::style;
use crate::svg_draw::{fonts, straight_bgra};

/// The most elements an SVG has once each `use` is what it points to.
const MAX_ELEMENTS: usize = 20_000;
/// How deep its elements nest.
const MAX_DEPTH: usize = 100;
/// About how many pixels are painted for one SVG, a costly one counting
/// more: a fraction of a second.
const MAX_PAINTED: f64 = 1.5e8;

/// How large to draw an SVG, whatever size it says it has, in device
/// pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Fit {
    Tall(u32),
    /// Its longer side.
    Square(u32),
    /// At its own size, at so many hundredths of a pixel per unit, but no
    /// taller than `most`.
    Own {
        per_unit: u32,
        most: u32,
    },
}

/// The colours an SVG is drawn in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Ink {
    /// Its own.
    Own,
    /// Its own, toned down as the providers' logos are.
    Quiet,
    /// Its shape in one colour, `0xRRGGBBAA`.
    One(u32),
}

/// One drawing wanted: equal ones look the same.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Ask {
    /// With the theme's colours filled in.
    pub svg: Arc<str>,
    pub fit: Fit,
    pub ink: Ink,
    /// The most pixels across; the rest is cut off at the right.
    pub widest: u32,
    /// Whether it turns, which needs [`Drawn::outline`].
    pub turns: bool,
}

pub struct Drawn {
    pub image: Arc<RenderImage>,
    /// The SVG as it was understood, which names no files and holds no
    /// text, where that is quick to draw.
    pub outline: Option<Arc<[u8]>>,
}

/// `svg` with the theme's colours in place of `var(--green)` and the like,
/// and with the namespaces that web pages do without and the reader
/// doesn't.
pub fn fill_in(svg: &str, named: impl Fn(&str) -> Option<Rgba>) -> Arc<str> {
    let mut out = String::with_capacity(svg.len() + 128);
    let mut rest = svg;
    if let Some(start) = svg.find("<svg") {
        let (before, tag) = svg.split_at(start + "<svg".len());
        out.push_str(before);
        rest = tag;
        let tag = &tag[..tag.find('>').unwrap_or(tag.len())];
        if !tag.contains("xmlns=") {
            out.push_str(" xmlns='http://www.w3.org/2000/svg'");
        }
        if svg.contains("xlink:") && !tag.contains("xmlns:xlink") {
            out.push_str(" xmlns:xlink='http://www.w3.org/1999/xlink'");
        }
        // What `currentColor` is.
        if !tag.contains(" color=") {
            out.push_str(&format!(" color='{}'", hex(style::text2())));
        }
    }
    while let Some((before, after)) = rest.split_once("var(") {
        let Some((inside, after)) = after.split_once(')') else {
            break;
        };
        out.push_str(before);
        let (name, otherwise) = match inside.split_once(',') {
            Some((name, otherwise)) => (name, Some(otherwise.trim())),
            None => (inside, None),
        };
        match (named(name.trim().trim_start_matches("--")), otherwise) {
            (Some(color), _) => out.push_str(&hex(color)),
            (None, Some(otherwise)) => out.push_str(otherwise),
            (None, None) => out.push_str(&hex(style::muted())),
        }
        rest = after;
    }
    out.push_str(rest);
    out.into()
}

fn hex(color: Rgba) -> String {
    format!("#{:08x}", bytes(color))
}

/// `color` as `0xRRGGBBAA`.
pub fn bytes(color: Rgba) -> u32 {
    let [r, g, b, a] =
        [color.r, color.g, color.b, color.a].map(|c| (c.clamp(0., 1.) * 255.).round() as u8);
    u32::from_be_bytes([r, g, b, a])
}

/// Draws `ask`; `None` for one that can't be read or would take too long.
pub fn draw(ask: &Ask) -> Option<Drawn> {
    let began = std::time::Instant::now();
    let tree = parse(&ask.svg)?;
    let (w, h) = (tree.size().width(), tree.size().height());
    let scale = match ask.fit {
        Fit::Tall(tall) => tall as f32 / h,
        Fit::Square(side) => side as f32 / w.max(h),
        Fit::Own { per_unit, most } => (per_unit as f32 / 100.).min(most as f32 / h),
    };
    let width = ((w * scale).round() as u32).clamp(1, ask.widest.max(1));
    let height = ((h * scale).round() as u32).clamp(1, 2048);
    let canvas = f64::from(width) * f64::from(height);
    Painted {
        left: MAX_PAINTED,
        scale: f64::from(scale),
        canvas,
    }
    .group(tree.root())?;
    let mut pixmap = tiny_skia::Pixmap::new(width, height)?;
    let transform = tiny_skia::Transform::from_scale(scale, scale);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    let mut pixels = straight_bgra(pixmap);
    match ask.ink {
        Ink::Own => {}
        Ink::Quiet => {
            for px in pixels.as_chunks_mut::<4>().0 {
                px[3] = (f32::from(px[3]) * QUIET).round() as u8;
            }
        }
        Ink::One(color) => {
            let [r, g, b, a] = color.to_be_bytes();
            for px in pixels.as_chunks_mut::<4>().0 {
                let alpha = (u32::from(px[3]) * u32::from(a) + 127) / 255;
                *px = [b, g, r, alpha as u8];
            }
        }
    }
    let buffer = image::ImageBuffer::from_raw(width, height, pixels)?;
    // The main thread reads the outline again at each new size.
    let outline = (ask.turns && began.elapsed().as_millis() < 20)
        .then(|| tree.to_string(&usvg::WriteOptions::default()))
        .map(|svg| svg.into_bytes().into());
    Some(Drawn {
        image: Arc::new(RenderImage::new([image::Frame::new(buffer)])),
        outline,
    })
}

/// How strong a logo in its own colours is.
pub const QUIET: f32 = 0.8;

fn parse(svg: &str) -> Option<usvg::Tree> {
    let xml = roxmltree::Document::parse_with_options(
        svg,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: 3 * MAX_ELEMENTS as u32,
            ..Default::default()
        },
    )
    .ok()?;
    Elements::new(&xml).count(xml.root_element(), None, 0)?;
    let mut options = usvg::Options {
        // The reader opens no file an SVG names. A picture it holds is
        // left out too, as `Painted` doesn't count what one costs.
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            ..Default::default()
        },
        ..usvg::Options::default()
    };
    if svg.contains("<text") {
        options.fontdb = fonts();
        options.font_resolver.select_font = Box::new(|font, fonts| select_font(font, fonts));
    }
    usvg::Tree::from_xmltree(&xml, &options).ok()
}

/// The font for a drawing's text: the one it names, else the one nearest
/// to the bar's, as the reader can't draw the system font itself.
fn select_font(font: &usvg::Font, fonts: &fontdb::Database) -> Option<fontdb::ID> {
    static USUAL: OnceLock<&str> = OnceLock::new();
    let there = |name: &str| {
        let families = &[fontdb::Family::Name(name)];
        let query = fontdb::Query {
            families,
            ..Default::default()
        };
        fonts.query(&query).is_some()
    };
    let usual = *USUAL.get_or_init(|| {
        ["SF Pro Text", "Helvetica Neue", "Helvetica", "Arial"]
            .into_iter()
            .find(|name| there(name))
            .unwrap_or("DejaVu Sans")
    });
    let mut families = Vec::new();
    for family in font.families() {
        match family {
            usvg::FontFamily::Named(name) => families.push(fontdb::Family::Name(name)),
            usvg::FontFamily::Monospace => {
                families.extend(["SF Mono", "Menlo", "DejaVu Sans Mono"].map(fontdb::Family::Name))
            }
            // Generic ones are the bar's too, the reader's own default
            // among them.
            _ => {}
        }
    }
    // The default when an SVG names none.
    families.retain(|f| *f != fontdb::Family::Name("Times New Roman"));
    families.push(fontdb::Family::Name(usual));
    let query = fontdb::Query {
        families: &families,
        weight: fontdb::Weight(font.weight()),
        stretch: fontdb::Stretch::Normal,
        style: match font.style() {
            usvg::FontStyle::Normal => fontdb::Style::Normal,
            usvg::FontStyle::Italic => fontdb::Style::Italic,
            usvg::FontStyle::Oblique => fontdb::Style::Oblique,
        },
    };
    fonts
        .query(&query)
        .or_else(|| fonts.faces().next().map(|face| face.id))
}

/// Counts what the reader would make of a document before it does: a few
/// lines whose `use`s, masks or markers multiply would keep it busy for
/// minutes.
struct Elements<'a, 'input> {
    ids: HashMap<&'a str, roxmltree::Node<'a, 'input>>,
    left: usize,
    /// Whether style rules may put markers anywhere.
    styled_markers: bool,
}

impl<'a, 'input: 'a> Elements<'a, 'input> {
    fn new(xml: &'a roxmltree::Document<'input>) -> Self {
        let marks = |n: &roxmltree::Node| {
            n.tag_name().name() == "style" && n.text().is_some_and(|t| t.contains("marker"))
        };
        Self {
            ids: (xml.descendants())
                .filter_map(|n| Some((n.attribute("id")?, n)))
                .collect(),
            left: MAX_ELEMENTS,
            styled_markers: xml.descendants().any(|n| marks(&n)),
        }
    }

    /// Counts `node`, in a marker drawn `times` over if any. `None` once
    /// there are too many.
    fn count(
        &mut self,
        node: roxmltree::Node<'a, 'input>,
        times: Option<usize>,
        depth: usize,
    ) -> Option<()> {
        if !node.is_element() {
            return Some(());
        }
        if depth > MAX_DEPTH {
            return None;
        }
        self.left = self.left.checked_sub(times.unwrap_or(1))?;
        let marked = (node.attributes()).any(|a| {
            a.name().starts_with("marker-") || a.name() == "style" && a.value().contains("marker")
        });
        let mut times = times;
        if node.tag_name().name() == "marker" {
            // One within another multiplies with each level.
            let inherits = |n: roxmltree::Node| {
                n.attributes().any(|a| {
                    a.name().starts_with("marker-")
                        || a.name() == "style" && a.value().contains("marker")
                })
            };
            if self.styled_markers || node.ancestors().any(inherits) {
                return None;
            }
            // One for each point of any path, at the most.
            let points = |n: roxmltree::Node| {
                let long = |name| n.attribute(name).map_or(0, str::len);
                (long("d") + long("points")) / 2 + 4
            };
            times = Some(node.document().descendants().map(points).sum());
        } else if marked && times.is_some() {
            return None;
        }
        if node.tag_name().name() == "use" {
            let link = (node.attribute("href"))
                .or_else(|| node.attribute(("http://www.w3.org/1999/xlink", "href")));
            let target = link
                .and_then(|link| link.trim().strip_prefix('#'))
                .and_then(|id| self.ids.get(id).copied());
            if let Some(target) = target {
                self.count(target, times, depth + 1)?;
            }
        }
        // The reader goes through these again wherever they are used.
        for id in node.attributes().flat_map(|a| links(a.value())) {
            if let Some(target) = self.ids.get(id).copied()
                && matches!(
                    target.tag_name().name(),
                    "mask" | "clipPath" | "pattern" | "filter"
                )
            {
                self.count(target, times, depth + 1)?;
            }
        }
        node.children()
            .try_for_each(|child| self.count(child, times, depth + 1))
    }
}

/// The ids an attribute names as `url(#id)`.
fn links(value: &str) -> impl Iterator<Item = &str> {
    value.split("url(").skip(1).filter_map(|rest| {
        let link = rest.split(')').next()?;
        link.trim_matches([' ', '"', '\'']).strip_prefix('#')
    })
}

/// Counts about how many pixels drawing a tree paints.
struct Painted {
    left: f64,
    /// Device pixels per unit.
    scale: f64,
    /// The image's pixels.
    canvas: f64,
}

impl Painted {
    fn spend(&mut self, pixels: f64) -> Option<()> {
        self.left -= pixels;
        // Not so for a sum that isn't a number either.
        (self.left > 0.).then_some(())
    }

    /// The pixels of a layer, which reaches at most twice the image's
    /// size past each edge.
    fn layer(&self, w: f32, h: f32) -> f64 {
        let area = f64::from(w) * f64::from(h) * self.scale * self.scale;
        area.min(25. * self.canvas) + 16.
    }

    fn group(&mut self, group: &usvg::Group) -> Option<()> {
        self.spend(20.)?;
        if group.should_isolate() {
            let bounds = group.abs_layer_bounding_box();
            let layer = self.layer(bounds.width(), bounds.height());
            self.spend(2. * layer)?;
            for filter in group.filters() {
                for primitive in filter.primitives() {
                    self.filter(primitive.kind(), layer)?;
                }
            }
            let mut clip = group.clip_path();
            while let Some(path) = clip {
                self.spend(3. * layer)?;
                self.group(path.root())?;
                clip = path.clip_path();
            }
            let mut mask = group.mask();
            while let Some(shape) = mask {
                self.spend(4. * layer)?;
                self.group(shape.root())?;
                mask = shape.mask();
            }
        }
        group.children().iter().try_for_each(|node| match node {
            usvg::Node::Group(group) => self.group(group),
            usvg::Node::Path(path) => self.path(path),
            usvg::Node::Text(text) => self.group(text.flattened()),
            // None is loaded.
            usvg::Node::Image(_) => Some(()),
        })
    }

    fn path(&mut self, path: &usvg::Path) -> Option<()> {
        let bounds = path.abs_stroke_bounding_box();
        let area = self
            .layer(bounds.width(), bounds.height())
            .min(self.canvas + 16.);
        self.spend(200. + 20. * path.data().len() as f64 + area)?;
        if let Some(fill) = path.fill() {
            self.paint(fill.paint())?;
        }
        if let Some(stroke) = path.stroke() {
            self.spend(20. * path.data().len() as f64 + area)?;
            if let Some(dashes) = stroke.dasharray() {
                let own = path.bounding_box();
                let long = f64::from(own.width() + own.height()) * path.data().len() as f64;
                let dash = f64::from(dashes.iter().sum::<f32>()) / dashes.len().max(1) as f64;
                self.spend(100. * long / dash)?;
            }
            self.paint(stroke.paint())?;
        }
        Some(())
    }

    fn paint(&mut self, paint: &usvg::Paint) -> Option<()> {
        match paint {
            usvg::Paint::Pattern(pattern) => {
                self.spend(20. * self.canvas)?;
                self.group(pattern.root())
            }
            _ => Some(()),
        }
    }

    fn filter(&mut self, kind: &usvg::filter::Kind, layer: f64) -> Option<()> {
        use usvg::filter::Kind;
        // A blur also walks its reach at the ends of each line.
        let blur = |x: f32, y: f32| {
            30. * layer + 10. * f64::from(x + y) * self.scale * (layer.sqrt() + self.canvas.sqrt())
        };
        let cost = match kind {
            Kind::GaussianBlur(f) => blur(f.std_dev_x().get(), f.std_dev_y().get()),
            Kind::DropShadow(f) => blur(f.std_dev_x().get(), f.std_dev_y().get()),
            Kind::Turbulence(f) => 200. * f64::from(f.num_octaves().max(1)) * layer,
            Kind::Morphology(f) => {
                let reach = |r: f32| (2. * f64::from(r) * self.scale).max(1.);
                4. * layer * (reach(f.radius_x().get()) * reach(f.radius_y().get())).min(layer)
            }
            Kind::ConvolveMatrix(f) => {
                4. * layer * f64::from(f.matrix().columns()) * f64::from(f.matrix().rows())
            }
            Kind::DiffuseLighting(_) | Kind::SpecularLighting(_) => 60. * layer,
            Kind::Merge(f) => 10. * layer * f.inputs().len() as f64,
            Kind::Image(f) => {
                self.group(f.root())?;
                10. * layer
            }
            _ => 20. * layer,
        };
        self.spend(cost)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(svg: &str) -> Ask {
        Ask {
            svg: fill_in(svg, |name| (name == "green").then(|| gpui::rgb(0x00ff00))),
            fit: Fit::Tall(26),
            ink: Ink::Own,
            widest: 480,
            turns: false,
        }
    }

    fn size(drawn: &Drawn) -> (i32, i32) {
        let size = drawn.image.size(0);
        (size.width.0, size.height.0)
    }

    /// The pixel at `x`, `y` as red, green, blue and alpha.
    fn at(drawn: &Drawn, x: usize, y: usize) -> [u8; 4] {
        let i = (y * size(drawn).0 as usize + x) * 4;
        let px = &drawn.image.as_bytes(0).unwrap()[i..i + 4];
        [px[2], px[1], px[0], px[3]]
    }

    const SQUARE: &str = "<svg viewBox='0 0 20 10'><rect width='10' height='10' \
                          fill='var(--green)'/></svg>";

    #[test]
    fn an_svg_as_agents_write_it_draws_in_the_themes_colours() {
        let drawn = draw(&ask(SQUARE)).unwrap();
        assert_eq!(size(&drawn), (52, 26));
        assert_eq!(at(&drawn, 5, 5), [0, 255, 0, 255]);
        assert_eq!(at(&drawn, 45, 5)[3], 0);

        let svg = "<svg viewBox='0 0 9 9'><rect id='a' width='9' height='9' fill='var(--x, #f00)'/>\
                   <use xlink:href='#a'/></svg>";
        assert_eq!(at(&draw(&ask(svg)).unwrap(), 5, 5), [255, 0, 0, 255]);
    }

    #[test]
    fn a_shape_takes_one_colour_and_a_logo_is_toned_down() {
        let one = draw(&Ask {
            ink: Ink::One(0x10203080),
            ..ask(SQUARE)
        });
        assert_eq!(at(&one.unwrap(), 5, 5), [0x10, 0x20, 0x30, 0x80]);
        let quiet = draw(&Ask {
            ink: Ink::Quiet,
            ..ask(SQUARE)
        });
        assert_eq!(at(&quiet.unwrap(), 5, 5), [0, 255, 0, 204]);
    }

    #[test]
    fn a_wide_one_is_cut_off_at_its_right_and_keeps_its_height() {
        let drawn = draw(&Ask {
            widest: 30,
            ..ask(SQUARE)
        })
        .unwrap();
        assert_eq!(size(&drawn), (30, 26));
        assert_eq!(at(&drawn, 24, 5)[3], 255);
        let own = |per_unit, most| {
            let fit = Fit::Own { per_unit, most };
            size(&draw(&Ask { fit, ..ask(SQUARE) }).unwrap())
        };
        assert_eq!(own(200, 480), (40, 20));
        assert_eq!(own(200, 10), (20, 10));
    }

    #[test]
    fn files_and_links_are_never_opened() {
        // Reading a pipe nobody writes to would never return.
        let dir = tempfile::tempdir().unwrap();
        let pipe = dir.path().join("pipe.png");
        let made = std::process::Command::new("mkfifo").arg(&pipe).status();
        assert!(made.unwrap().success());
        let svg = format!(
            "<svg viewBox='0 0 10 10'><image href='{}' width='10' height='10'/>\
             <rect width='5' height='5' fill='#fff'/></svg>",
            pipe.display()
        );
        let drawn = draw(&Ask {
            turns: true,
            ..ask(&svg)
        })
        .unwrap();
        assert_eq!(at(&drawn, 2, 2), [255; 4]);
        if let Some(outline) = drawn.outline {
            assert!(!String::from_utf8_lossy(&outline).contains("pipe"));
        }
    }

    #[test]
    fn slow_ones_are_refused_quickly() {
        let nested: String = (1..9)
            .map(|i| {
                let uses = format!("<use href='#g{}'/>", i - 1).repeat(10);
                format!("<g id='g{i}'>{uses}</g>")
            })
            .collect();
        let deep = format!("{}{}", "<g>".repeat(5000), "</g>".repeat(5000));
        let markers = format!(
            "<marker id='m'><g>{}</g></marker><path d='{}' marker-mid='url(#m)'/>",
            "<rect width='1' height='1'/>".repeat(500),
            "M0 0L1 1".repeat(2000)
        );
        let blurs = "<g filter='url(#f)'><rect width='9' height='9'/></g>".repeat(800);
        let mask = |i: usize| {
            format!(
                "<mask id='m{i}'><g mask='url(#m{0})'><rect width='9' height='9'/></g>\
                 <g mask='url(#m{0})'><rect width='9' height='9'/></g></mask>",
                i + 1
            )
        };
        let masks: String = (0..30).map(mask).collect();
        let patterns = masks
            .replace("<mask", "<pattern width='1' height='1'")
            .replace("</mask", "</pattern")
            .replace("mask=", "fill=");
        let cases = [
            (
                "nested uses",
                format!("<rect id='g0' width='1' height='1'/>{nested}"),
            ),
            ("deep", deep),
            ("markers", markers),
            (
                "huge blur",
                "<filter id='f'><feGaussianBlur stdDeviation='99999999'/></filter>\
                 <rect width='9' height='9' filter='url(#f)'/>"
                    .to_owned(),
            ),
            (
                "many blurs",
                format!("<filter id='f'><feGaussianBlur stdDeviation='3'/></filter>{blurs}"),
            ),
            (
                "masks in masks",
                format!("{masks}<rect width='9' height='9' mask='url(#m0)'/>"),
            ),
            (
                "patterns in patterns",
                format!("{patterns}<rect width='9' height='9' fill='url(#m0)'/>"),
            ),
            (
                "tiny dashes",
                "<path d='M0 0H9V9H0Z' stroke='#fff' stroke-dasharray='.0000001'/>".to_owned(),
            ),
        ];
        for (name, inside) in cases {
            let began = std::time::Instant::now();
            let svg = format!("<svg viewBox='0 0 10 10'>{inside}</svg>");
            let large = Ask {
                fit: Fit::Tall(480),
                ..ask(&svg)
            };
            assert!(draw(&large).is_none(), "{name} was drawn");
            let took = began.elapsed();
            assert!(took.as_secs() < 3, "{name} took {took:?}");
        }
    }

    #[test]
    fn what_cannot_be_read_draws_nothing() {
        for svg in ["<svg", "<p>no</p>", "<svg></g>"] {
            assert!(draw(&ask(svg)).is_none(), "{svg}");
        }
    }
}
