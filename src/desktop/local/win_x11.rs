//! X11 window focus through EWMH: ask the window manager to activate a window.
//! xcap can list X11 windows but has no way to bring one forward.

use crate::proto::*;
use std::time::Duration;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{Atom, AtomEnum, ClientMessageEvent, ConnectionExt, EventMask, Window as XWindow};
use x11rb::rust_connection::RustConnection;

/// How long the window manager gets to act on a request before it counts as refused.
const ACTIVATION_CHECKS: u32 = 40;
const ACTIVATION_CHECK_EVERY: Duration = Duration::from_millis(25);

/// Whether windows are managed by an X11 window manager. `DISPLAY` alone does not say so: a
/// Wayland session sets it too, for XWayland.
fn is_x11(wayland_display: bool, display: bool) -> bool {
    display && !wayland_display
}

pub fn is_session() -> bool {
    is_x11(std::env::var_os("WAYLAND_DISPLAY").is_some(), std::env::var_os("DISPLAY").is_some())
}

fn activation_message(net_active_window: Atom, window: XWindow, current: XWindow) -> ClientMessageEvent {
    // Source 2 is a pager acting for the user; 1, an application, would be subject to the window
    // manager's focus-stealing prevention.
    ClientMessageEvent::new(32, window, net_active_window, [2, x11rb::CURRENT_TIME, current, 0, 0])
}

fn window_id(w: &Window) -> Result<XWindow> {
    XWindow::try_from(w.id)
        .ok()
        .filter(|id| *id != x11rb::NONE)
        .ok_or_else(|| RdcError::NotFound(format!("window {} is not an X11 window", w.id)))
}

fn xe(e: impl std::fmt::Display) -> RdcError {
    RdcError::Backend(format!("x11: {e}"))
}

/// The values of a 32-bit list property on the root window; empty when it is not set.
fn root_list(conn: &RustConnection, root: XWindow, property: Atom, kind: AtomEnum) -> Result<Vec<u32>> {
    let reply = conn.get_property(false, root, property, kind, 0, 4096).map_err(xe)?.reply().map_err(xe)?;
    Ok(reply.value32().map(Iterator::collect).unwrap_or_default())
}

/// Bring `w` forward and wait until the window manager reports it active, so that input sent
/// next goes to it. Blocks for up to a second.
pub fn focus(w: &Window) -> Result<()> {
    let window = window_id(w)?;
    let (conn, screen) = x11rb::connect(None).map_err(xe)?;
    let root = conn.setup().roots[screen].root;
    let atom = |name: &str| -> Result<Atom> {
        Ok(conn.intern_atom(false, name.as_bytes()).map_err(xe)?.reply().map_err(xe)?.atom)
    };
    let net_active_window = atom("_NET_ACTIVE_WINDOW")?;
    if !root_list(&conn, root, atom("_NET_SUPPORTED")?, AtomEnum::ATOM)?.contains(&net_active_window) {
        return Err(RdcError::Unsupported("window focus: no window manager with _NET_ACTIVE_WINDOW".into()));
    }
    let active = || -> Result<XWindow> {
        Ok(root_list(&conn, root, net_active_window, AtomEnum::WINDOW)?.first().copied().unwrap_or(x11rb::NONE))
    };
    conn.send_event(
        false,
        root,
        EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
        activation_message(net_active_window, window, active()?),
    )
    .map_err(xe)?
    .check()
    .map_err(xe)?;
    for _ in 0..ACTIVATION_CHECKS {
        if active()? == window {
            return Ok(());
        }
        std::thread::sleep(ACTIVATION_CHECK_EVERY);
    }
    Err(RdcError::Backend(format!("the window manager did not bring window {window} forward")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wayland_session_with_xwayland_is_not_x11() {
        assert!(is_x11(false, true));
        assert!(!is_x11(true, true));
        assert!(!is_x11(false, false));
    }

    /// EWMH: data[0] is the source indication. 2 is a pager acting for the user, which window
    /// managers honour; 1 (an application) is subject to focus-stealing prevention.
    #[test]
    fn activation_is_requested_as_the_user() {
        let m = activation_message(77, 0x0040_0003, 0x0060_0001);
        assert_eq!((m.format, m.window, m.type_), (32, 0x0040_0003, 77));
        assert_eq!(m.data.as_data32(), [2, 0, 0x0060_0001, 0, 0]);
    }

    #[test]
    fn an_id_that_is_no_x11_window_is_not_found() {
        let w = |id| Window {
            id,
            pid: 1,
            app: "editor".into(),
            title: "notes".into(),
            rect: Rect { x: 0, y: 0, w: 1, h: 1 },
            focused: false,
            minimized: false,
        };
        assert_eq!(window_id(&w(0x0040_0003)).unwrap(), 0x0040_0003);
        assert!(matches!(window_id(&w(1 << 32)), Err(RdcError::NotFound(_))));
        assert!(matches!(window_id(&w(0)), Err(RdcError::NotFound(_))));
    }
}
