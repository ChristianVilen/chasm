//! XPC from the host to a service inside a simulator.
//!
//! A service's port is looked up in the device's bootstrap namespace and made
//! into a connection with two private libxpc functions. Adapted from Meta's
//! idb (FBSimulatorControl/XPC), MIT licence, Copyright (c) Meta Platforms,
//! Inc. and affiliates.

use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use block2::{Block, RcBlock, StackBlock};
use objc2::runtime::Bool;
use serde_json::{Map, Value};

use super::core_simulator::{SimDevice, symbol};
use super::error::{Result, SimulatorError};

type RawObject = *mut c_void;

#[repr(C)]
struct XpcType {
    _opaque: [u8; 0],
}

unsafe extern "C" {
    static _xpc_type_dictionary: XpcType;
    static _xpc_type_array: XpcType;
    static _xpc_type_bool: XpcType;
    static _xpc_type_int64: XpcType;
    static _xpc_type_uint64: XpcType;
    static _xpc_type_double: XpcType;
    static _xpc_type_string: XpcType;
    static _xpc_type_error: XpcType;
    static _xpc_error_connection_interrupted: XpcType;

    fn xpc_get_type(object: RawObject) -> *const XpcType;
    fn xpc_release(object: RawObject);
    fn xpc_dictionary_create(
        keys: *const *const c_char,
        values: *const RawObject,
        n: usize,
    ) -> RawObject;
    fn xpc_dictionary_set_value(dictionary: RawObject, key: *const c_char, value: RawObject);
    fn xpc_dictionary_apply(
        dictionary: RawObject,
        applier: &Block<dyn Fn(*const c_char, RawObject) -> Bool + '_>,
    ) -> bool;
    fn xpc_array_create(objects: *const RawObject, n: usize) -> RawObject;
    fn xpc_array_append_value(array: RawObject, value: RawObject);
    fn xpc_array_apply(
        array: RawObject,
        applier: &Block<dyn Fn(usize, RawObject) -> Bool + '_>,
    ) -> bool;
    fn xpc_bool_create(value: bool) -> RawObject;
    fn xpc_bool_get_value(object: RawObject) -> bool;
    fn xpc_int64_create(value: i64) -> RawObject;
    fn xpc_int64_get_value(object: RawObject) -> i64;
    fn xpc_uint64_create(value: u64) -> RawObject;
    fn xpc_uint64_get_value(object: RawObject) -> u64;
    fn xpc_double_create(value: f64) -> RawObject;
    fn xpc_double_get_value(object: RawObject) -> f64;
    fn xpc_string_create(value: *const c_char) -> RawObject;
    fn xpc_string_get_string_ptr(object: RawObject) -> *const c_char;
    fn xpc_data_create(bytes: *const c_void, length: usize) -> RawObject;
    fn xpc_connection_create_from_endpoint(endpoint: RawObject) -> RawObject;
    fn xpc_connection_set_event_handler(connection: RawObject, handler: &Block<dyn Fn(RawObject)>);
    fn xpc_connection_resume(connection: RawObject);
    fn xpc_connection_cancel(connection: RawObject);
    fn xpc_connection_send_message(connection: RawObject, message: RawObject);
    fn xpc_connection_send_message_with_reply(
        connection: RawObject,
        message: RawObject,
        queue: *mut c_void,
        handler: &Block<dyn Fn(RawObject)>,
    );
}

/// An owned reference to an XPC object.
struct Object(NonNull<c_void>);

// SAFETY: XPC objects are reference counted atomically, connections may be
// used from any thread and values here are not changed once built.
unsafe impl Send for Object {}
// SAFETY: as above.
unsafe impl Sync for Object {}

impl Object {
    /// Takes over a reference that a create function returned.
    fn owned(raw: RawObject) -> Option<Self> {
        NonNull::new(raw).map(Self)
    }

    fn raw(&self) -> RawObject {
        self.0.as_ptr()
    }
}

impl Drop for Object {
    fn drop(&mut self) {
        // SAFETY: this owns one reference.
        unsafe { xpc_release(self.raw()) }
    }
}

/// A value to send. The receivers decode each type strictly, so signed and
/// unsigned numbers are not interchangeable.
#[derive(Clone, Debug)]
pub(crate) enum Xpc {
    Bool(bool),
    Int(i64),
    Uint(u64),
    Double(f64),
    String(String),
    Data(Vec<u8>),
    Array(Vec<Xpc>),
    Dict(Vec<(&'static str, Xpc)>),
}

impl From<&str> for Xpc {
    fn from(text: &str) -> Self {
        Xpc::String(text.to_owned())
    }
}

impl Xpc {
    fn build(&self) -> Object {
        // A NUL can't be in a C string; nothing sent here has one.
        let c_string = |s: &str| CString::new(s).unwrap_or_default();
        // SAFETY: the create functions copy what they are given and return an
        // owned object, and set and append retain the value.
        let raw = unsafe {
            match self {
                Xpc::Bool(v) => xpc_bool_create(*v),
                Xpc::Int(v) => xpc_int64_create(*v),
                Xpc::Uint(v) => xpc_uint64_create(*v),
                Xpc::Double(v) => xpc_double_create(*v),
                Xpc::String(v) => xpc_string_create(c_string(v).as_ptr()),
                Xpc::Data(v) => xpc_data_create(v.as_ptr().cast(), v.len()),
                Xpc::Array(items) => {
                    let array = xpc_array_create(std::ptr::null(), 0);
                    for item in items {
                        xpc_array_append_value(array, item.build().raw());
                    }
                    array
                }
                Xpc::Dict(entries) => {
                    let dict = xpc_dictionary_create(std::ptr::null(), std::ptr::null(), 0);
                    for (key, value) in entries {
                        xpc_dictionary_set_value(dict, c_string(key).as_ptr(), value.build().raw());
                    }
                    dict
                }
            }
        };
        Object::owned(raw).expect("XPC values are only null when out of memory")
    }
}

/// Reads a received object. Types a reply here has no use for become null.
///
/// # Safety
///
/// `object` must be a live XPC object.
unsafe fn read(object: RawObject) -> Value {
    // SAFETY: the caller's object is live, each getter is used on its own
    // type, and the blocks don't outlive the calls they are passed to.
    unsafe {
        let kind = xpc_get_type(object);
        let is = |t: &XpcType| std::ptr::eq(kind, t);
        if is(&_xpc_type_dictionary) {
            let map = std::cell::RefCell::new(Map::new());
            let block = StackBlock::new(|key: *const c_char, value: RawObject| {
                let key = CStr::from_ptr(key).to_string_lossy().into_owned();
                map.borrow_mut().insert(key, read(value));
                Bool::YES
            });
            xpc_dictionary_apply(object, &block);
            Value::Object(map.take())
        } else if is(&_xpc_type_array) {
            let items = std::cell::RefCell::new(Vec::new());
            let block = StackBlock::new(|_: usize, value: RawObject| {
                items.borrow_mut().push(read(value));
                Bool::YES
            });
            xpc_array_apply(object, &block);
            Value::Array(items.take())
        } else if is(&_xpc_type_bool) {
            xpc_bool_get_value(object).into()
        } else if is(&_xpc_type_int64) {
            xpc_int64_get_value(object).into()
        } else if is(&_xpc_type_uint64) {
            xpc_uint64_get_value(object).into()
        } else if is(&_xpc_type_double) {
            xpc_double_get_value(object).into()
        } else if is(&_xpc_type_string) {
            CStr::from_ptr(xpc_string_get_string_ptr(object))
                .to_string_lossy()
                .into()
        } else {
            Value::Null
        }
    }
}

/// What the other side has done to a connection.
#[derive(Debug, Default)]
struct Health {
    /// The service ended. The next message starts it again, but it has
    /// forgotten everything the connection told it.
    interruptions: AtomicU64,
    /// The connection is finished.
    invalid: AtomicBool,
}

/// A connection to one service in one device.
pub(crate) struct Connection {
    raw: Object,
    service: &'static str,
    health: Arc<Health>,
}

impl Connection {
    pub(crate) fn open(device: &SimDevice, service: &'static str) -> Result<Self> {
        type EndpointFromPort = unsafe extern "C" fn(u32, u64, u64) -> RawObject;
        type EnableSim2Host = unsafe extern "C" fn(RawObject);
        let endpoint = symbol("xpc_endpoint_create_mach_port_4sim")?;
        let enable = symbol("xpc_connection_enable_sim2host_4sim")?;
        let port = device.lookup(service)?;
        let failed = || SimulatorError::Unavailable(format!("a connection to {service}"));
        // SAFETY: the signatures are those idb uses. The endpoint takes over
        // the port's send right.
        let raw = unsafe {
            let endpoint: EndpointFromPort = std::mem::transmute(endpoint);
            let enable: EnableSim2Host = std::mem::transmute(enable);
            let endpoint = Object::owned(endpoint(port, 0, 0)).ok_or_else(failed)?;
            let raw = Object::owned(xpc_connection_create_from_endpoint(endpoint.raw()))
                .ok_or_else(failed)?;
            // Without this the service sees a peer and never a message.
            enable(raw.raw());
            raw
        };
        let health = Arc::new(Health::default());
        let seen = Arc::clone(&health);
        let handler = RcBlock::new(move |event: RawObject| {
            // SAFETY: XPC passes a live object.
            unsafe {
                if !std::ptr::eq(xpc_get_type(event), &_xpc_type_error) {
                    return;
                }
                let interrupted = &raw const _xpc_error_connection_interrupted;
                if std::ptr::eq(event.cast_const().cast(), interrupted) {
                    seen.interruptions.fetch_add(1, Ordering::Release);
                } else {
                    seen.invalid.store(true, Ordering::Release);
                }
            }
        });
        // SAFETY: the connection copies the handler and starts suspended.
        unsafe {
            xpc_connection_set_event_handler(raw.raw(), &handler);
            xpc_connection_resume(raw.raw());
        }
        Ok(Self {
            raw,
            service,
            health,
        })
    }

    pub(crate) fn is_valid(&self) -> bool {
        !self.health.invalid.load(Ordering::Acquire)
    }

    /// How many times the service has ended and forgotten this connection.
    pub(crate) fn interruptions(&self) -> u64 {
        self.health.interruptions.load(Ordering::Acquire)
    }

    pub(crate) fn send(&self, message: &Xpc) {
        // SAFETY: both objects are live; the connection retains the message.
        unsafe { xpc_connection_send_message(self.raw.raw(), message.build().raw()) }
    }

    /// Sends `message` and waits for its reply.
    pub(crate) fn request(&self, message: &Xpc, limit: Duration) -> Result<Value> {
        let (answer, answered) = mpsc::sync_channel(1);
        let handler = RcBlock::new(move |reply: RawObject| {
            // SAFETY: XPC passes a live object.
            let reply = unsafe {
                (!std::ptr::eq(xpc_get_type(reply), &_xpc_type_error)).then(|| read(reply))
            };
            // The waiter may have given up.
            let _ = answer.try_send(reply);
        });
        // SAFETY: both objects are live. The connection copies the handler,
        // and a null queue is the default one.
        unsafe {
            xpc_connection_send_message_with_reply(
                self.raw.raw(),
                message.build().raw(),
                std::ptr::null_mut(),
                &handler,
            );
        }
        match answered.recv_timeout(limit) {
            Ok(Some(reply)) => Ok(reply),
            Ok(None) | Err(_) => Err(SimulatorError::Unresponsive(self.service)),
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        // SAFETY: cancelling is allowed at any time after resuming.
        unsafe { xpc_connection_cancel(self.raw.raw()) }
    }
}

impl std::fmt::Debug for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connection")
            .field("service", &self.service)
            .field("health", &self.health)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn values_keep_their_types_through_xpc() {
        let sent = Xpc::Dict(vec![
            ("yes", Xpc::Bool(true)),
            ("int", Xpc::Int(-3)),
            ("uint", Xpc::Uint(u64::MAX)),
            ("double", Xpc::Double(0.5)),
            ("text", "ä".into()),
            ("list", Xpc::Array(vec![Xpc::Int(1), Xpc::Dict(vec![])])),
            ("data", Xpc::Data(vec![1, 2])),
        ]);
        let object = sent.build();
        // SAFETY: `object` is live.
        let read = unsafe { read(object.raw()) };
        assert_eq!(
            read,
            json!({"yes": true, "int": -3, "uint": u64::MAX, "double": 0.5, "text": "ä",
                "list": [1, {}], "data": null})
        );
    }
}
