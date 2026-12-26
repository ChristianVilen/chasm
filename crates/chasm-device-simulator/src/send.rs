//! Messages to CoreSimulator's and SimulatorKit's objects.
//!
//! Many of them are proxies that answer `respondsToSelector:` for methods
//! their classes don't define, which `objc2::msg_send!` refuses in debug
//! builds. These helpers ask the object first, then send directly.
//!
//! A proxy raises an exception when it can't pass a message on, which would
//! end the process. Here it is an error, as a missing method is.

use std::cell::Cell;
use std::ffi::CStr;
use std::mem::transmute;
use std::panic::AssertUnwindSafe;

use objc2::encode::EncodeReturn;
use objc2::exception;
use objc2::ffi::objc_msgSend;
use objc2::msg_send;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Sel};
use objc2_foundation::{NSError, NSString};

use crate::Error;

pub fn responds(object: &AnyObject, selector: &CStr) -> bool {
    let selector = Sel::register(selector);
    // SAFETY: every object of these frameworks is an `NSObject` or a proxy
    // that implements its protocol.
    let asked = || unsafe { msg_send![object, respondsToSelector: selector] };
    exception::catch(AssertUnwindSafe(asked)).unwrap_or(false)
}

/// Whether instances of a class have a method, without an instance.
pub fn class_has(class: &AnyClass, selector: &CStr) -> bool {
    class.instance_method(Sel::register(selector)).is_some()
}

/// A method that takes up to five objects, blocks, queues or places for an
/// error.
///
/// # Safety
///
/// The method takes `N` pointers, which are what it expects, and returns an
/// `R` of at most 16 bytes.
pub unsafe fn call<R: EncodeReturn, const N: usize>(
    on: &AnyObject,
    selector: &'static CStr,
    arguments: [*const (); N],
) -> Result<R, Error> {
    let class = || on.class().name().to_string_lossy().into_owned();
    let method = selector.to_str().unwrap_or("?");
    if !responds(on, selector) {
        return Err(Error::Method {
            class: class(),
            method,
        });
    }
    let mut all = [std::ptr::null::<()>(); 5];
    all[..N].copy_from_slice(&arguments);
    let [a, b, c, d, e] = all;
    type Send<R> = unsafe extern "C-unwind" fn(
        &AnyObject,
        Sel,
        *const (),
        *const (),
        *const (),
        *const (),
        *const (),
    ) -> R;
    // SAFETY: by this function's contract. The method doesn't look at the
    // arguments past `N`.
    let sent = || unsafe {
        let send: Send<R> = transmute(objc_msgSend as unsafe extern "C-unwind" fn());
        send(on, Sel::register(selector), a, b, c, d, e)
    };
    exception::catch(AssertUnwindSafe(sent)).map_err(|raised| Error::Raised {
        class: class(),
        method,
        reason: raised.map_or_else(|| "no reason given".to_owned(), |e| e.to_string()),
    })
}

/// A method that returns an object or nil.
///
/// # Safety
///
/// As for [`call`], and the object isn't the caller's to release.
pub unsafe fn call_for_object<const N: usize>(
    on: &AnyObject,
    selector: &'static CStr,
    arguments: [*const (); N],
) -> Result<Option<Retained<AnyObject>>, Error> {
    // SAFETY: by this function's contract.
    unsafe {
        let found: *mut AnyObject = call(on, selector, arguments)?;
        Ok(Retained::retain_autoreleased(found))
    }
}

/// An object-returning method without arguments.
pub fn object(
    from: &AnyObject,
    selector: &'static CStr,
) -> Result<Option<Retained<AnyObject>>, Error> {
    // SAFETY: a getter, by the names these crates ask for: it takes nothing
    // and returns an autoreleased object.
    unsafe { call_for_object(from, selector, []) }
}

/// The text of a string-valued or describable property.
pub fn text(from: &AnyObject, selector: &'static CStr) -> Result<Option<String>, Error> {
    let Some(value) = object(from, selector)? else {
        return Ok(None);
    };
    let text = object(&value, c"description")?;
    let text = text.and_then(|text| text.downcast::<NSString>().ok());
    Ok(text.map(|text| text.to_string()))
}

/// Where a method that may fail puts its `NSError`, its last argument.
#[derive(Debug)]
pub struct Failure(Cell<*mut NSError>);

impl Default for Failure {
    fn default() -> Self {
        Self(Cell::new(std::ptr::null_mut()))
    }
}

impl Failure {
    pub fn place(&self) -> *const () {
        self.0.as_ptr().cast_const().cast()
    }

    /// What the method said.
    pub fn reason(&self) -> String {
        // SAFETY: null, or the autoreleased error the method has just put
        // there.
        let error = unsafe { self.0.get().as_ref() };
        error.map_or_else(
            || "no reason given".to_owned(),
            |error| error.localizedDescription().to_string(),
        )
    }
}

#[cfg(test)]
mod tests {
    use objc2_foundation::NSArray;

    use super::*;

    #[test]
    fn an_exception_is_an_error() {
        let empty = NSArray::<AnyObject>::new();
        let beyond = std::ptr::without_provenance(7);
        // SAFETY: the method takes an index, and raises for this one.
        let found = unsafe { call_for_object(&empty, c"objectAtIndex:", [beyond]) };
        let Err(Error::Raised { method, .. }) = found else {
            panic!("{found:?}");
        };
        assert_eq!(method, "objectAtIndex:");
        // SAFETY: the method returns an `NSUInteger`.
        assert_eq!(unsafe { call(&empty, c"count", []) }, Ok(0usize));
    }

    /// As a method of CoreSimulator's that another Xcode names differently.
    #[test]
    fn a_missing_method_isnt_called() {
        let missing = |on: &AnyObject, name: &str| {
            let error = object(on, c"chasmMadeUp").unwrap_err();
            assert!(
                matches!(&error, Error::Method { class, method: "chasmMadeUp" }
                    if class.contains(name)),
                "{error}"
            );
        };
        let four = NSString::from_str("four");
        missing(&four, "String");
        missing(objc2::class!(NSObject).as_ref(), "NSObject");
        // SAFETY: the method returns an `NSUInteger`.
        assert_eq!(unsafe { call(&four, c"length", []) }, Ok(4usize));
        assert_eq!(text(&four, c"lowercaseString"), Ok(Some("four".into())));
    }
}
