//! One built-in screen of a device: its framebuffer and what it reports.

use std::ffi::CStr;

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_core_foundation::{CFRetained, Type as _};
use objc2_foundation::NSUUID;
use objc2_io_surface::{IOSurfaceLockOptions, IOSurfaceRef};

use chasm_device_simulator::screens::{self, PROPERTIES};
use chasm_device_simulator::send;

use super::callback::callback;
use super::{Missing, name};
use crate::geometry::Orientation;

const REGISTER: &CStr = c"registerScreenCallbacksWithUUID:callbackQueue:frameCallback:surfacesChangedCallback:propertiesChangedCallback:";
const UNREGISTER: &CStr = c"unregisterScreenCallbacksWithUUID:";
const SURFACE: &CStr = c"framebufferSurface";
const ID: &CStr = c"screenID";

const BGRA: u32 = u32::from_be_bytes(*b"BGRA");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenEvent {
    /// The framebuffer's contents changed.
    Drew,
    /// The framebuffer is another surface now, or there is none.
    SurfaceChanged,
    PropertiesChanged,
}

/// A screen and the callbacks it has been given. Dropping it stops them.
pub struct Screen {
    /// SimulatorKit stops calling back, without a word, once this is
    /// released.
    descriptor: Retained<AnyObject>,
    id: u32,
    callbacks: Option<Retained<NSUUID>>,
}

impl Screen {
    /// `Ok(None)` for a screen that isn't built in.
    pub fn built_in(descriptor: Retained<AnyObject>) -> Result<Option<Self>, Missing> {
        let missing = |method| Missing::Method {
            owner: "the screen descriptor".to_owned(),
            method: name(method),
        };
        for method in [REGISTER, UNREGISTER, SURFACE, PROPERTIES] {
            if !send::responds(&descriptor, method) {
                return Err(missing(method));
            }
        }
        let Ok(Some(properties)) = send::object(&descriptor, PROPERTIES) else {
            return Ok(None);
        };
        let built_in = screens::is_built_in(&properties).map_err(|_| missing(c"screenType"))?;
        // SAFETY: its type in SimulatorKit's `SimScreenProperties`.
        let id = unsafe { send::call::<u32, 0>(&properties, ID, []) }.map_err(|_| missing(ID))?;
        Ok(built_in.then_some(Self {
            descriptor,
            id,
            callbacks: None,
        }))
    }

    pub fn id(&self) -> u32 {
        self.id
    }

    /// Calls `event` on `queue` from now on. SimulatorKit says at once that
    /// the surface changed if there is one.
    pub fn watch(
        &mut self,
        queue: &DispatchQueue,
        event: impl Fn(ScreenEvent) + Clone + Send + 'static,
    ) -> Result<(), Missing> {
        let uuid = NSUUID::new();
        let on = |what| {
            let event = event.clone();
            callback(move || event(what))
        };
        let drew = on(ScreenEvent::Drew);
        let surfaces = on(ScreenEvent::SurfaceChanged);
        let properties = on(ScreenEvent::PropertiesChanged);
        // SAFETY: a UUID, a queue and three blocks, all of which the method
        // retains.
        let registered = unsafe {
            send::call::<(), 5>(
                &self.descriptor,
                REGISTER,
                [
                    Retained::as_ptr(&uuid).cast(),
                    std::ptr::from_ref(queue).cast(),
                    RcBlock::as_ptr(&drew).cast(),
                    RcBlock::as_ptr(&surfaces).cast(),
                    RcBlock::as_ptr(&properties).cast(),
                ],
            )
        };
        if registered.is_err() {
            return Err(Missing::Service("a screen refused callbacks".to_owned()));
        }
        self.callbacks = Some(uuid);
        Ok(())
    }

    /// The framebuffer, which the simulator redraws in place. Costs a round
    /// trip to CoreSimulator of a few milliseconds.
    pub fn surface(&self) -> Result<Option<Framebuffer>, Missing> {
        let Ok(Some(surface)) = send::object(&self.descriptor, SURFACE) else {
            return Ok(None);
        };
        // SAFETY: an `IOSurface`, which is toll-free bridged.
        let surface = unsafe { &*Retained::as_ptr(&surface).cast::<IOSurfaceRef>() }.retain();
        let format = surface.pixel_format();
        if format != BGRA {
            let format = String::from_utf8_lossy(&format.to_be_bytes()).into_owned();
            return Err(Missing::PixelFormat(format));
        }
        Ok(Some(Framebuffer(surface)))
    }

    pub fn orientation(&self) -> Orientation {
        Orientation::from_raw(screens::orientation(&self.descriptor).unwrap_or_default())
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        if let Some(uuid) = &self.callbacks {
            // SAFETY: takes the UUID the callbacks were registered with.
            let _ = unsafe {
                send::call::<(), 1>(
                    &self.descriptor,
                    UNREGISTER,
                    [Retained::as_ptr(uuid).cast()],
                )
            };
        }
    }
}

/// A screen's live framebuffer, always in the screen's own portrait layout.
#[derive(Clone)]
pub struct Framebuffer(pub CFRetained<IOSurfaceRef>);

impl Framebuffer {
    /// Changes with every write to the surface.
    pub fn seed(&self) -> u32 {
        self.0.seed()
    }

    /// The colors of `columns` by `rows` points spread over it, row by row, or
    /// none if it can't be read.
    pub fn sample(&self, columns: usize, rows: usize) -> Vec<[u8; 3]> {
        let options = IOSurfaceLockOptions::ReadOnly;
        // SAFETY: the surface is locked while it is read, and each point is
        // inside it.
        unsafe {
            if self.0.lock(options, std::ptr::null_mut()) != 0 {
                return Vec::new();
            }
            let base = self.0.base_address().as_ptr().cast::<u8>();
            let (width, height) = (self.0.width(), self.0.height());
            let stride = self.0.bytes_per_row();
            // In the middle of its part of the screen.
            let at = |part: usize, parts: usize, size: usize| (2 * part + 1) * size / (2 * parts);
            let points = (0..rows).flat_map(|row| (0..columns).map(move |column| (row, column)));
            let colors = points
                .map(|(row, column)| {
                    let from = at(row, rows, height) * stride + at(column, columns, width) * 4;
                    base.add(from).cast::<[u8; 3]>().read()
                })
                .collect();
            self.0.unlock(options, std::ptr::null_mut());
            colors
        }
    }

    /// Whether anything but black is on it, looking at every fourth row.
    pub fn is_lit(&self) -> bool {
        let options = IOSurfaceLockOptions::ReadOnly;
        // SAFETY: the surface is locked while its rows are read, and each row
        // is inside it.
        unsafe {
            if self.0.lock(options, std::ptr::null_mut()) != 0 {
                return false;
            }
            let (base, stride) = (self.0.base_address(), self.0.bytes_per_row());
            let width = self.0.width() * 4;
            let rows = (0..self.0.height()).step_by(4).map(|y| {
                std::slice::from_raw_parts(base.as_ptr().cast::<u8>().add(y * stride), width)
            });
            let lit = crate::lit::any_lit(rows);
            self.0.unlock(options, std::ptr::null_mut());
            lit
        }
    }
}
