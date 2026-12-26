//! The mask of a simulator's screen, which its device type names and Xcode's
//! own window cuts the picture with.

use std::path::{Path, PathBuf};

use objc2::rc::Retained;
use objc2_core_foundation::{CFURL, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGContext, CGImageAlphaInfo, CGPDFBox, CGPDFDocument, CGPDFPage,
};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString, NSURL};

use crate::outline::{Coverage, Outline};

/// Where the types of simulated devices are.
const TYPES: &str = "Library/Developer/CoreSimulator/Profiles/DeviceTypes";
/// How wide a mask is drawn to be traced, in pixels: about a phone's own.
const ACROSS: f64 = 1200.;

/// The shape of a built-in screen of the simulated `model`, with the device
/// upright. `screen` is its [`crate::Geometry::screen`], and 0 the main one.
/// `None` if this Mac doesn't know the model, or its mask can't be read.
pub fn outline(model: &str, screen: u32) -> Option<Outline> {
    let bundle = bundle(model)?;
    let resources = bundle.join("Contents/Resources");
    match name(&resources, screen)? {
        Some(mask) => trace(&resources.join(format!("{mask}.pdf"))),
        None => Some(Outline::square()),
    }
}

/// The size of the main screen of the simulated `model` in points, with the
/// device upright, and its pixels per point. `None` if this Mac doesn't know
/// the model.
pub fn screen(model: &str) -> Option<(f32, f32, f32)> {
    let displays = built_in(&bundle(model)?.join("Contents/Resources"));
    let of = |key| get::<NSNumber>(displays.first()?, key).map(|n| n.as_f32());
    let (width, height, scale) = (of("width")?, of("height")?, of("scale")?);
    (width > 0. && height > 0. && scale > 0.).then(|| (width / scale, height / scale, scale))
}

fn bundle(model: &str) -> Option<PathBuf> {
    if model.is_empty() || model.contains('/') {
        return None;
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    [Some(PathBuf::from("/")), home]
        .into_iter()
        .flatten()
        .map(|root| root.join(TYPES).join(format!("{model}.simdevicetype")))
        .find(|bundle| bundle.is_dir())
}

type Plist = NSDictionary<NSString>;

/// The name of the screen's mask; `Some(None)` for a screen without one.
fn name(resources: &Path, screen: u32) -> Option<Option<String>> {
    let built_in = built_in(resources);
    let id = |display: &Plist| get::<NSNumber>(display, "screenID").map(|id| id.as_u32());
    let display = (built_in.iter())
        .find(|display| id(display) == Some(screen))
        .or_else(|| built_in.first());
    if let Some(mask) = display.and_then(|display| text(display, "framebufferMaskIdentifier")) {
        return Some(Some(mask));
    }
    Some(text(&*read(resources, "profile.plist")?, "framebufferMask"))
}

fn read(resources: &Path, file: &str) -> Option<Retained<Plist>> {
    let url = NSURL::from_file_path(resources.join(file))?;
    // SAFETY: a property list's keys are strings.
    unsafe { NSDictionary::<NSString>::dictionaryWithContentsOfURL_error(&url) }.ok()
}

/// The screens that are part of the device, the main one first.
fn built_in(resources: &Path) -> Vec<Retained<Plist>> {
    let capabilities = read(resources, "capabilities.plist");
    let displays = capabilities.and_then(|all| {
        let inner = get::<NSDictionary>(&all, "capabilities");
        // SAFETY: as above.
        let inner = inner.map(|inner| unsafe { Retained::cast_unchecked::<Plist>(inner) });
        get::<NSArray>(&inner.unwrap_or(all), "displays")
    });
    (displays.iter())
        .flat_map(|displays| displays.iter())
        .filter_map(|display| display.downcast::<NSDictionary>().ok())
        // SAFETY: as above.
        .map(|display| unsafe { Retained::cast_unchecked::<Plist>(display) })
        .filter(|display| text(display, "displayType").as_deref() == Some("integrated"))
        .collect()
}

fn get<T: objc2::DowncastTarget>(from: &Plist, key: &str) -> Option<Retained<T>> {
    from.objectForKey(&NSString::from_str(key))?.downcast().ok()
}

fn text(from: &Plist, key: &str) -> Option<String> {
    get::<NSString>(from, key).map(|text| text.to_string())
}

fn trace(pdf: &Path) -> Option<Outline> {
    let (width, height, alpha) = draw(pdf, ACROSS)?;
    Outline::trace(&Coverage {
        width,
        height,
        stride: width,
        alpha: &alpha,
    })
}

/// How much of each pixel the mask covers, drawn `across` pixels wide.
fn draw(pdf: &Path, across: f64) -> Option<(usize, usize, Vec<u8>)> {
    let url = CFURL::from_file_path(pdf)?;
    let document = CGPDFDocument::with_url(Some(&url))?;
    let page = CGPDFDocument::page(Some(&document), 1)?;
    let page = Some(&*page);
    let bounds = CGPDFPage::box_rect(page, CGPDFBox::MediaBox);
    let CGSize { width, height } = bounds.size;
    if !(width > 0. && height > 0. && (0.1..10.).contains(&(height / width))) {
        return None;
    }
    let size = (across as usize, (across * height / width).round() as usize);
    let mut alpha = vec![0u8; size.0 * size.1];
    {
        // SAFETY: `alpha` has a byte for each pixel, and outlives the
        // context.
        let context = unsafe {
            CGBitmapContextCreate(
                alpha.as_mut_ptr().cast(),
                size.0,
                size.1,
                8,
                size.0,
                None,
                CGImageAlphaInfo::Only.0,
            )
        }?;
        let context = Some(&*context);
        CGContext::scale_ctm(context, size.0 as f64 / width, size.1 as f64 / height);
        CGContext::translate_ctm(context, -bounds.origin.x, -bounds.origin.y);
        CGContext::draw_pdf_page(context, page);
    }
    Some((size.0, size.1, alpha))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every type of iPhone and iPad this Mac has, with the masks of all its
    /// screens.
    #[test]
    fn no_outline_shows_more_than_its_mask() {
        let types = Path::new("/").join(TYPES);
        let mut seen = std::collections::HashSet::new();
        for bundle in std::fs::read_dir(types).into_iter().flatten().flatten() {
            let model = bundle.file_name().to_string_lossy().into_owned();
            if !model.starts_with("iP") {
                continue;
            }
            let resources = bundle.path().join("Contents/Resources");
            for screen in 0..4 {
                let Some(Some(mask)) = name(&resources, screen) else {
                    continue;
                };
                if seen.insert(mask.clone()) {
                    compare(&resources.join(format!("{mask}.pdf")), &model);
                }
            }
        }
    }

    fn compare(pdf: &Path, model: &str) {
        let outline = trace(pdf).unwrap_or_else(|| panic!("no outline of {model}"));
        // At another size, so that the pixels fall elsewhere.
        let (width, height, alpha) = draw(pdf, 1571.).unwrap();
        let at = |x: usize, y: usize| alpha[y * width + x];
        // Whether all around a pixel can be seen as well.
        let deep = |x: usize, y: usize| {
            let near = |v: usize, most: usize| [v.saturating_sub(2), v, (v + 2).min(most - 1)];
            (near(y, height).iter()).all(|&y| near(x, width).iter().all(|&x| at(x, y) == 255))
        };
        for y in 0..height {
            let middle = (y as f32 + 0.5) / height as f32;
            let mut ends = crossings(outline.points(), middle);
            ends.extend(crossings(outline.notch(), middle));
            for x in 0..width {
                let middle = (x as f32 + 0.5) / width as f32;
                let shown = ends.iter().filter(|&&end| end <= middle).count() % 2 == 1;
                assert!(!shown || at(x, y) > 0, "{model} shows {x}, {y}");
                assert!(shown || !deep(x, y), "{model} hides {x}, {y}");
            }
        }
    }

    /// Where the polygon's sides are at the height `y`.
    fn crossings(points: &[[f32; 2]], y: f32) -> Vec<f32> {
        (0..points.len())
            .filter_map(|i| {
                let ([ax, ay], [bx, by]) = (points[i], points[(i + 1) % points.len()]);
                ((ay <= y) != (by <= y)).then(|| ax + (bx - ax) * (y - ay) / (by - ay))
            })
            .collect()
    }
}
