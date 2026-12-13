//! Hand the desktop's one-use activation token to the window system.
//! GPUI's activate_window can only request a token of its own.

use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};

pub(super) fn activate(window: &gpui::Window, token: Option<&str>) {
    if let Some(token) = token
        && let Ok(surface) = HasWindowHandle::window_handle(window)
        && let Ok(display) = window.display_handle()
    {
        let result = match (surface.as_raw(), display.as_raw()) {
            (RawWindowHandle::Wayland(surface), RawDisplayHandle::Wayland(display)) => {
                wayland::activate(display.display, surface.surface, token)
            }
            (RawWindowHandle::Xcb(surface), RawDisplayHandle::Xcb(display)) => {
                let Some(connection) = display.connection else {
                    return window.activate_window();
                };
                x11::activate(connection, surface.window.get(), token)
            }
            _ => return window.activate_window(),
        };
        if result.is_ok() {
            return;
        }
    }
    window.activate_window();
}

/// xdg-activation on GPUI's own Wayland connection, which GPUI only uses
/// with tokens it asked for itself.
mod wayland {
    use std::ffi::c_void;
    use std::ptr::NonNull;

    use anyhow::Result;
    use wayland_backend::client::{Backend, ObjectId};
    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::wl_registry::WlRegistry;
    use wayland_client::protocol::wl_surface::WlSurface;
    use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
    use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;

    struct State;

    impl Dispatch<WlRegistry, GlobalListContents> for State {
        fn event(
            _: &mut Self,
            _: &WlRegistry,
            _: <WlRegistry as Proxy>::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    delegate_noop!(State: ignore XdgActivationV1);

    pub(super) fn activate(
        display: NonNull<c_void>,
        surface: NonNull<c_void>,
        token: &str,
    ) -> Result<()> {
        // SAFETY: GPUI's borrowed display and surface outlive this call.
        // Guest mode leaves the display open and the private queue only
        // dispatches our registry events.
        let backend = unsafe { Backend::from_foreign_display(display.as_ptr().cast()) };
        let connection = Connection::from_backend(backend);
        let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), surface.as_ptr().cast()) }?;
        let surface = WlSurface::from_id(&connection, id)?;
        let (globals, queue) = registry_queue_init::<State>(&connection)?;
        let activation = globals.bind::<XdgActivationV1, _, _>(&queue.handle(), 1..=1, ());
        globals.destroy();
        let activation = activation?;
        activation.activate(token.to_owned(), &surface);
        activation.destroy();
        connection.flush()?;
        Ok(())
    }
}

/// Startup notification and `_NET_ACTIVE_WINDOW` on GPUI's own X11
/// connection, with the time the launch began, which GPUI leaves unset.
mod x11 {
    use std::ffi::c_void;
    use std::ptr::NonNull;

    use anyhow::Result;
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{
        Atom, ClientMessageEvent, ConnectionExt as _, EventMask, Window,
    };
    use x11rb::xcb_ffi::XCBConnection;

    /// `_NET_ACTIVE_WINDOW`'s source for a request from an application.
    const FROM_APPLICATION: u32 = 1;
    /// How much of a startup notification message one client message holds.
    const CHUNK: usize = 20;

    /// Activates `window` for the launch `startup_id`, and tells the
    /// launcher that launch is done.
    pub(super) fn activate(
        connection: NonNull<c_void>,
        window: Window,
        startup_id: &str,
    ) -> Result<()> {
        // SAFETY: `connection` is GPUI's live XCB connection, which this
        // borrows without closing.
        let conn = unsafe { XCBConnection::from_raw_xcb_connection(connection.as_ptr(), false) }?;
        let root = conn.get_geometry(window)?.reply()?.root;
        let atom = |name: &str| -> Result<Atom> {
            Ok(conn.intern_atom(false, name.as_bytes())?.reply()?.atom)
        };
        let (begin, more) = (atom("_NET_STARTUP_INFO_BEGIN")?, atom("_NET_STARTUP_INFO")?);
        for (index, chunk) in remove_message(startup_id).chunks(CHUNK).enumerate() {
            let mut data = [0_u8; CHUNK];
            data[..chunk.len()].copy_from_slice(chunk);
            let kind = if index == 0 { begin } else { more };
            conn.send_event(
                false,
                root,
                EventMask::PROPERTY_CHANGE,
                ClientMessageEvent::new(8, window, kind, data),
            )?;
        }
        let time = launch_time(startup_id).unwrap_or(x11rb::CURRENT_TIME);
        let active = atom("_NET_ACTIVE_WINDOW")?;
        conn.send_event(
            false,
            root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            ClientMessageEvent::new(32, window, active, [FROM_APPLICATION, time, 0, 0, 0]),
        )?;
        conn.flush()?;
        Ok(())
    }

    /// The X server time a launch began, which launchers put at the end of
    /// the id, as in `kwin-1234-5678_TIME87654321`.
    pub(super) fn launch_time(startup_id: &str) -> Option<u32> {
        startup_id.rsplit_once("_TIME")?.1.parse().ok()
    }

    /// The startup notification message that ends the launch `startup_id`,
    /// with its terminating NUL.
    pub(super) fn remove_message(startup_id: &str) -> Vec<u8> {
        let mut quoted = String::with_capacity(startup_id.len() + 2);
        for character in startup_id.chars() {
            if matches!(character, '"' | '\\') {
                quoted.push('\\');
            }
            quoted.push(character);
        }
        format!("remove: ID=\"{quoted}\"\0").into_bytes()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_launch_time_comes_from_the_end_of_its_id() {
            assert_eq!(launch_time("kwin-1234-5678_TIME87654321"), Some(87654321));
            assert_eq!(launch_time("no-time"), None);
            assert_eq!(launch_time("bad_TIMEsoon"), None);
        }

        #[test]
        fn a_remove_message_quotes_the_id_and_ends_in_nul() {
            assert_eq!(
                remove_message(r#"a "b"\c"#),
                b"remove: ID=\"a \\\"b\\\"\\\\c\"\0".to_vec()
            );
        }
    }
}
