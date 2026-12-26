//! The layer that shows a live device's pictures over the window's own
//! drawing, so that they don't wait for the main thread or for a redraw of
//! the window, nor for the pace an inactive window is held to.
//!
//! The window draws the picture as well whenever it draws the pane. So the
//! layer can go at any time, and does where the window has something to show
//! over the picture: a menu, a tooltip, a card, the inspector. When it comes
//! and goes is up to [`super::over`].

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use chasm_device_capture::Glass;
use gpui::{App, Bounds, Pixels, Rgba, Window, point, px};
use objc2::msg_send;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::NSView;
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGMutablePath};
use objc2_quartz_core::{CALayer, CAShapeLayer, CATransaction, kCAFillRuleEvenOdd};

use super::marks::Mark;
use super::over::{Over, SEEN, Step};
use super::rim::Rim;

/// Where the window has the picture, and all else of it that the layer has
/// to be like.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Place {
    pub screen: Bounds<Pixels>,
    /// What of it the screen has.
    pub rim: Rim,
    /// The picture's own size.
    pub picture: Option<(u32, u32)>,
    pub scale: f32,
}

/// The layer in the window, which goes with this.
struct Hung {
    glass: Arc<Glass>,
    marks: Vec<Mark>,
    mark_layers: Vec<Retained<CALayer>>,
}

impl Drop for Hung {
    fn drop(&mut self) {
        at_once(|| self.glass.layer().removeFromSuperlayer());
    }
}

#[derive(Default)]
struct Hanging {
    over: Over<Place>,
    hung: Option<Hung>,
    /// The one that is to go, which outlives the pane by a moment.
    leaving: Rc<RefCell<Option<Hung>>>,
}

/// The pane's hold on the layer. A paint, which has it for a moment, shares
/// it with the pane.
#[derive(Clone, Default)]
pub(super) struct Hanger(Rc<RefCell<Hanging>>);

/// Who shows the pictures from here on.
pub(super) enum Shows {
    AsBefore,
    /// A layer that has just been hung, and knows no picture yet.
    Glass(Arc<Glass>),
    Window,
}

impl Hanger {
    /// The window is being painted with the picture at `place`, and `marks`
    /// over it, or with what no layer can show.
    pub fn painted(
        &self,
        place: Option<(Place, Vec<Mark>)>,
        window: &Window,
        cx: &mut App,
    ) -> Shows {
        let mut hanging = self.0.borrow_mut();
        let (place, marks) = place.unzip();
        match (hanging.over.drawn(place.clone(), Instant::now()), place) {
            (Step::Leave, _) => {
                hanging.take_away(cx);
                Shows::Window
            }
            (Step::Up, Some(place)) => {
                // It may still be there if the app was busy.
                hanging.leaving.take();
                hanging.hung = Hung::new(&place, window);
                let Some(hung) = &mut hanging.hung else {
                    hanging.over.failed();
                    return Shows::Window;
                };
                hung.mark(marks.unwrap_or_default(), &place, window);
                Shows::Glass(hung.glass.clone())
            }
            (_, Some(place)) => {
                if let Some(hung) = &mut hanging.hung {
                    hung.fit(&place, window);
                    hung.mark(marks.unwrap_or_default(), &place, window);
                }
                Shows::AsBefore
            }
            (_, None) => Shows::AsBefore,
        }
    }

    /// Takes the layer away once what the window draws next is on the glass.
    pub fn leave(&self, cx: &App) {
        let mut hanging = self.0.borrow_mut();
        hanging.over = Over::default();
        hanging.take_away(cx);
    }
}

impl Hanging {
    fn take_away(&mut self, cx: &App) {
        if let Some(hung) = self.hung.take() {
            let leaving = Rc::new(RefCell::new(Some(hung)));
            self.leaving = leaving.clone();
            cx.spawn(async move |cx| {
                cx.background_executor().timer(SEEN).await;
                leaving.take();
            })
            .detach();
        }
    }
}

impl Hung {
    fn new(place: &Place, window: &Window) -> Option<Self> {
        let view = crate::macos::ns_view(window).ok()?;
        let parent = view.layer()?;
        let glass = match Glass::new() {
            Ok(glass) => Arc::new(glass),
            Err(why) => {
                eprintln!("chasm-app: no layer for the device's screen: {why}");
                return None;
            }
        };
        let hung = Self {
            glass,
            marks: Vec::new(),
            mark_layers: Vec::new(),
        };
        hung.fit(place, window);
        let size = place.screen.size;
        at_once(|| {
            let layer = hung.glass.layer();
            let height = view.bounds().size.height;
            layer.setFrame(rect(place.screen, (!view.isFlipped()).then_some(height)));
            layer.setContentsScale(place.scale.into());
            layer.setMasksToBounds(true);
            if !place.rim.is_square() {
                let from_below = (!view.isFlipped()).then_some(f64::from(size.height));
                let mask = CAShapeLayer::new();
                mask.setFrame(rect(Bounds::new(point(px(0.), px(0.)), size), None));
                mask.setContentsScale(place.scale.into());
                let shape: Vec<_> = place.rim.on_screen().collect();
                mask.setPath(Some(&path(shape.iter().map(|p| p.as_slice()), from_below)));
                // SAFETY: a constant of Core Animation's.
                mask.setFillRule(unsafe { kCAFillRuleEvenOdd });
                // SAFETY: the mask is new, and in no other layer.
                unsafe { layer.setMask(Some(&mask)) };
            }
            parent.addSublayer(layer);
        });
        Some(hung)
    }

    /// Tells the glass its size, which stays, and how often the display it is
    /// on refreshes.
    fn fit(&self, place: &Place, window: &Window) {
        let Ok(view) = crate::macos::ns_view(window) else {
            return;
        };
        let every = 1_000_000_000 / refreshes(view).max(1);
        let pixels = |side: Pixels| (f32::from(side) * place.scale).round() as u32;
        let size = place.screen.size;
        (self.glass).resize((pixels(size.width), pixels(size.height)), every);
    }

    /// Has `marks` over the picture, and no others.
    fn mark(&mut self, marks: Vec<Mark>, place: &Place, window: &Window) {
        if self.marks == marks {
            return;
        }
        let Ok(view) = crate::macos::ns_view(window) else {
            return;
        };
        let size = place.screen.size;
        let from_below = (!view.isFlipped()).then_some(f64::from(size.height));
        at_once(|| {
            for layer in self.mark_layers.drain(..) {
                layer.removeFromSuperlayer();
            }
            for mark in &marks {
                let over = match mark {
                    Mark::Ring {
                        bounds,
                        corner,
                        line,
                        fill,
                        color: of_line,
                    } => {
                        let mut bounds = *bounds;
                        bounds.origin -= place.screen.origin;
                        let over = CALayer::new();
                        over.setFrame(rect(bounds, from_below));
                        over.setCornerRadius((*corner).into());
                        over.setBorderWidth((*line).into());
                        over.setBorderColor(Some(&color(*of_line)));
                        over.setBackgroundColor(Some(&color(*fill)));
                        over
                    }
                    Mark::Filled {
                        points,
                        color: of_area,
                    } => {
                        let points: Vec<_> =
                            points.iter().map(|at| *at - place.screen.origin).collect();
                        let over = CAShapeLayer::new();
                        over.setFrame(rect(Bounds::new(point(px(0.), px(0.)), size), None));
                        over.setContentsScale(place.scale.into());
                        over.setPath(Some(&path([points.as_slice()], from_below)));
                        over.setFillColor(Some(&color(*of_area)));
                        Retained::into_super(over)
                    }
                };
                self.glass.layer().addSublayer(&over);
                self.mark_layers.push(over);
            }
        });
        self.marks = marks;
    }
}

/// `bounds`, which are from the top left, in a layer that counts from its
/// lower end if it is given its `height`.
fn rect(bounds: Bounds<Pixels>, height: Option<f64>) -> CGRect {
    let (x, y) = (f64::from(bounds.origin.x), f64::from(bounds.origin.y));
    let size = CGSize::new(bounds.size.width.into(), bounds.size.height.into());
    let y = height.map_or(y, |height| height - y - size.height);
    CGRect::new(CGPoint::new(x, y), size)
}

/// The shape of `polygons` in a layer, which counts from its lower end if it
/// is given its `height`.
fn path<'a>(
    polygons: impl IntoIterator<Item = &'a [gpui::Point<Pixels>]>,
    height: Option<f64>,
) -> CFRetained<CGMutablePath> {
    let path = CGMutablePath::new();
    for polygon in polygons {
        let points: Vec<CGPoint> = (polygon.iter())
            .map(|at| {
                let (x, y) = (f64::from(at.x), f64::from(at.y));
                CGPoint::new(x, height.map_or(y, |height| height - y))
            })
            .collect();
        // SAFETY: as many points as there are, and no transform.
        unsafe {
            CGMutablePath::add_lines(Some(&path), std::ptr::null(), points.as_ptr(), points.len())
        };
        CGMutablePath::close_subpath(Some(&path));
    }
    path
}

fn color(of: Rgba) -> CFRetained<CGColor> {
    CGColor::new_srgb(of.r.into(), of.g.into(), of.b.into(), of.a.into())
}

/// The most refreshes a second of the display the view is on.
fn refreshes(view: &NSView) -> u64 {
    let most: isize = view.window().map_or(0, |native| {
        // SAFETY: a live NSWindow on the main thread; a window on no screen
        // has none, and nil answers 0.
        unsafe {
            let screen: *mut AnyObject = msg_send![&*native, screen];
            msg_send![screen, maximumFramesPerSecond]
        }
    });
    most.try_into().unwrap_or(0).max(60)
}

/// Changes layers without the animation Core Animation gives a change.
fn at_once(change: impl FnOnce()) {
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    change();
    CATransaction::commit();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_from_the_top_is_put_from_the_lower_end() {
        let bounds = Bounds::new(point(px(10.), px(20.)), gpui::size(px(30.), px(40.)));
        assert_eq!(rect(bounds, None).origin, CGPoint::new(10., 20.));
        assert_eq!(rect(bounds, Some(100.)).origin, CGPoint::new(10., 40.));
    }
}
