//! One Mach message: an ID, port rights and bytes.

use std::mem::size_of;
use std::ptr;

use mach2::kern_return::KERN_SUCCESS;
use mach2::message::{
    MACH_MSG_PORT_DESCRIPTOR, MACH_MSG_TYPE_COPY_SEND, MACH_MSG_TYPE_MOVE_SEND, MACH_MSGH_BITS,
    MACH_MSGH_BITS_COMPLEX, MACH_RCV_MSG, MACH_RCV_TIMEOUT, MACH_SEND_INTERRUPTED,
    MACH_SEND_INVALID_DEST, MACH_SEND_MSG, MACH_SEND_TIMED_OUT, MACH_SEND_TIMEOUT, audit_token_t,
    mach_msg, mach_msg_audit_trailer_t, mach_msg_body_t, mach_msg_destroy, mach_msg_header_t,
    mach_msg_port_descriptor_t, mach_msg_return_t,
};
use mach2::port::MACH_PORT_NULL;

use super::{ReceiveRight, SendRight};
use crate::wire::MAX_SLOTS;

/// Room for the largest message, with space for payloads to grow.
const BUFFER: usize = 4096;
const HEADER: usize = size_of::<mach_msg_header_t>();
const BODY: usize = size_of::<mach_msg_body_t>();
const DESCRIPTOR: usize = size_of::<mach_msg_port_descriptor_t>();
const TRAILER: usize = size_of::<mach_msg_audit_trailer_t>();
/// `MACH_RCV_TRAILER_ELEMENTS(MACH_RCV_TRAILER_AUDIT)`, in trailer format 0.
const AUDIT_TRAILER: i32 = 3 << 24;

const _: () = assert!(HEADER + BODY + MAX_SLOTS * DESCRIPTOR + TRAILER + 1024 <= BUFFER);

/// Aligned as the kernel wants messages.
#[repr(C, align(8))]
struct Buffer([u8; BUFFER]);

impl Buffer {
    fn new() -> Self {
        Self([0; BUFFER])
    }

    fn header(&mut self) -> *mut mach_msg_header_t {
        self.0.as_mut_ptr().cast()
    }

    /// # Safety
    ///
    /// `T` is a plain structure of integers.
    unsafe fn read<T: Copy>(&self, at: usize) -> Option<T> {
        let bytes = self.0.get(at..at.checked_add(size_of::<T>())?)?;
        // SAFETY: inside the buffer, and any bytes are a `T`.
        Some(unsafe { ptr::read_unaligned(bytes.as_ptr().cast()) })
    }

    /// # Safety
    ///
    /// `T` is a plain structure of integers.
    unsafe fn write<T: Copy>(&mut self, at: usize, value: T) {
        let bytes = &mut self.0[at..at + size_of::<T>()];
        // SAFETY: inside the buffer.
        unsafe { ptr::write_unaligned(bytes.as_mut_ptr().cast(), value) };
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SendError {
    #[error("the other side is gone")]
    Gone,
    #[error("the other side has stopped reading")]
    Full,
    #[error("Mach send error {0:#x}")]
    Other(mach_msg_return_t),
}

/// Sends a message, with a copy of each right in `ports`. Never waits: a full
/// queue is [`SendError::Full`].
pub fn send(to: &SendRight, id: i32, ports: &[SendRight], payload: &[u8]) -> Result<(), SendError> {
    let mut buffer = Buffer::new();
    let mut at = HEADER;
    let mut bits = MACH_MSGH_BITS(MACH_MSG_TYPE_COPY_SEND, 0);
    // SAFETY: Mach's structures are plain integers.
    unsafe {
        if !ports.is_empty() {
            bits |= MACH_MSGH_BITS_COMPLEX;
            let count = mach_msg_body_t {
                msgh_descriptor_count: ports.len() as u32,
            };
            buffer.write(at, count);
            at += BODY;
            for port in ports {
                let descriptor =
                    mach_msg_port_descriptor_t::new(port.raw(), MACH_MSG_TYPE_COPY_SEND);
                buffer.write(at, descriptor);
                at += DESCRIPTOR;
            }
        }
        buffer.0[at..at + payload.len()].copy_from_slice(payload);
        // The kernel takes whole words only.
        at = (at + payload.len()).next_multiple_of(4);
        buffer.write(
            0,
            mach_msg_header_t {
                msgh_bits: bits,
                msgh_size: at as u32,
                msgh_remote_port: to.raw(),
                msgh_local_port: MACH_PORT_NULL,
                msgh_voucher_port: MACH_PORT_NULL,
                msgh_id: id,
            },
        );
    }
    // SAFETY: a whole message in a buffer of its size, naming rights that the
    // borrows keep alive.
    let status = unsafe {
        mach_msg(
            buffer.header(),
            MACH_SEND_MSG | MACH_SEND_TIMEOUT,
            at as u32,
            0,
            MACH_PORT_NULL,
            0,
            MACH_PORT_NULL,
        )
    };
    if matches!(status, MACH_SEND_TIMED_OUT | MACH_SEND_INTERRUPTED) {
        // The kernel hands an undelivered message back with rights of its own.
        // SAFETY: the buffer holds that message.
        unsafe { mach_msg_destroy(buffer.header()) };
    }
    match status {
        KERN_SUCCESS => Ok(()),
        MACH_SEND_INVALID_DEST => Err(SendError::Gone),
        MACH_SEND_TIMED_OUT => Err(SendError::Full),
        other => Err(SendError::Other(other)),
    }
}

/// A message and who sent it, by the kernel's word.
#[derive(Debug)]
pub struct Received {
    pub id: i32,
    pub ports: Vec<SendRight>,
    pub payload: Vec<u8>,
    pub sender: audit_token_t,
}

/// The next queued message, if there is one. What carries anything but send
/// rights and bytes is dropped, rights and all.
pub fn receive(from: &ReceiveRight) -> Option<Received> {
    loop {
        let mut buffer = Buffer::new();
        // SAFETY: a buffer of the size given; the right is alive.
        let status = unsafe {
            mach_msg(
                buffer.header(),
                MACH_RCV_MSG | MACH_RCV_TIMEOUT | AUDIT_TRAILER,
                0,
                BUFFER as u32,
                from.raw(),
                0,
                MACH_PORT_NULL,
            )
        };
        match status {
            KERN_SUCCESS => {}
            // The kernel has dropped a message that didn't fit.
            mach2::message::MACH_RCV_TOO_LARGE => continue,
            _ => return None,
        }
        if let Some(message) = parse(&buffer) {
            return Some(message);
        }
        // SAFETY: a received message whose rights no one has taken.
        unsafe { mach_msg_destroy(buffer.header()) };
    }
}

/// Takes the message's rights if the whole message is as expected, and none
/// otherwise.
fn parse(buffer: &Buffer) -> Option<Received> {
    // SAFETY (each read): Mach's structures are plain integers.
    let header: mach_msg_header_t = unsafe { buffer.read(0) }?;
    let end = header.msgh_size as usize;
    let trailer: mach_msg_audit_trailer_t = unsafe { buffer.read(end.next_multiple_of(4)) }?;
    if (trailer.msgh_trailer_size as usize) < TRAILER {
        return None;
    }
    let mut at = HEADER;
    let mut names = Vec::new();
    if header.msgh_bits & MACH_MSGH_BITS_COMPLEX != 0 {
        let body: mach_msg_body_t = unsafe { buffer.read(at) }?;
        at += BODY;
        for _ in 0..body.msgh_descriptor_count {
            let descriptor: mach_msg_port_descriptor_t = unsafe { buffer.read(at) }?;
            // A received send right is marked as a moved one.
            if u32::from(descriptor.type_) != MACH_MSG_PORT_DESCRIPTOR
                || u32::from(descriptor.disposition) != MACH_MSG_TYPE_MOVE_SEND
            {
                return None;
            }
            names.push(descriptor.name);
            at += DESCRIPTOR;
        }
    }
    let payload = buffer.0.get(at..end)?.to_vec();
    Some(Received {
        id: header.msgh_id,
        // A right whose port has died is left out.
        // SAFETY: each name came with a reference that is now ours.
        ports: names
            .into_iter()
            .filter_map(|name| unsafe { SendRight::from_raw(name) })
            .collect(),
        payload,
        sender: trailer.msgh_audit,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_carries_bytes_rights_and_its_sender() {
        let inbox = ReceiveRight::new().unwrap();
        let other = ReceiveRight::new().unwrap();
        let to = inbox.send_right().unwrap();
        assert!(receive(&inbox).is_none());

        send(&to, 7, &[other.send_right().unwrap()], &[1, 2, 3, 4]).unwrap();
        send(&to, 8, &[], &[]).unwrap();
        let first = receive(&inbox).unwrap();
        assert_eq!((first.id, &first.payload[..]), (7, &[1, 2, 3, 4][..]));
        assert_eq!(first.sender.val[5], std::process::id());
        // The right works.
        send(&first.ports[0], 9, &[], &[5, 0, 0, 0]).unwrap();
        assert_eq!(receive(&other).unwrap().id, 9);
        assert_eq!(receive(&inbox).unwrap().id, 8);
        assert!(receive(&inbox).is_none());
    }

    #[test]
    fn a_full_or_dead_port_is_an_error_and_never_a_wait() {
        let inbox = ReceiveRight::new().unwrap();
        let to = inbox.send_right().unwrap();
        let carried = ReceiveRight::new().unwrap();
        let rights = [carried.send_right().unwrap()];
        let sent = (0..10_000)
            .take_while(|_| send(&to, 1, &rights, &[]) != Err(SendError::Full))
            .count();
        assert!((1..10_000).contains(&sent));
        // The message handed back left the rights it named intact.
        send(&rights[0], 2, &[], &[]).unwrap();
        assert_eq!(receive(&carried).unwrap().id, 2);
        drop(inbox);
        assert_eq!(send(&to, 1, &rights, &[]), Err(SendError::Gone));
    }
}
