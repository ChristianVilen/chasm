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
