//! Drawing the device's pictures in the window as large as they are there.
//!
//! A screen has some pixels for each that the pane has for it. GPUI samples
//! too few of them, and thin lines would come and go with the pane's size.

#[cfg(target_os = "macos")]
use gpui::{Bounds, Pixels, Window};

/// What the pane's pictures are made smaller with. A paint, which has it for
/// a moment, shares it with the pane.
#[derive(Clone, Default)]
pub(super) struct Fitting {
    #[cfg(target_os = "macos")]
    fitter: std::rc::Rc<std::cell::RefCell<Option<chasm_device_capture::Fitter>>>,
    /// Pictures are drawn as they are, as nobody sees them.
    #[cfg(target_os = "macos")]
    pub idle: bool,
}

#[cfg(target_os = "macos")]
impl Fitting {
    /// Paints a picture over `bounds`. It has `luma_scale` luma samples to a
    /// pixel each way, and `id` tells it from the pane's others.
    pub fn paint(
        &self,
        picture: &chasm_device_capture::Picture,
        luma_scale: u32,
        id: impl std::hash::Hash,
        bounds: Bounds<Pixels>,
        window: &mut Window,
    ) {
        use std::hash::{DefaultHasher, Hasher as _};
        if self.idle {
            return window.paint_surface(bounds, picture.buffer().clone());
        }
        let mut hasher = DefaultHasher::new();
        id.hash(&mut hasher);
        let scale = window.scale_factor();
        let pixels = |side: Pixels| (f32::from(side) * scale).round() as u32;
        let size = (pixels(bounds.size.width), pixels(bounds.size.height));
        let mut fitter = self.fitter.borrow_mut();
        if fitter.is_none() {
            *fitter = chasm_device_capture::Fitter::new().ok();
        }
        let fitted = (fitter.as_mut())
            .and_then(|fitter| fitter.fit(picture, luma_scale, hasher.finish(), size));
        let picture = fitted.as_ref().unwrap_or(picture);
        window.paint_surface(bounds, picture.buffer().clone());
    }
}
