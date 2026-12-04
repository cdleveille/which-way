//! Which processes own visible X11 windows, asked from the X server (Xwayland).
//!
//! Used to settle "Mixed" socket results: a process connected to both Wayland and X11 that owns
//! no X11 window must be showing its windows (if any) over Wayland. The extra X11 connection is
//! a side channel from a library loaded into it, such as the Steam overlay.
//!
//! Window owners come from the X-Resource extension (`LocalClientPID`), which reports the PID the
//! X server sees, i.e. the host PID even for apps in a PID namespace. `_NET_WM_PID` is the
//! fallback. If any window's owner can't be determined, the answer is "unknown" (`None`): one
//! unattributed window could belong to any process.

use std::collections::HashSet;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::res::{self, ClientIdMask, ClientIdSpec};
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, MapState, Window};

const TIMEOUT: Duration = Duration::from_secs(1);

/// PIDs owning at least one visible X11 window on display `:<display>`, or `None` if that can't
/// be determined completely (no X server, timeout, or a window whose owner is unknown).
pub fn window_owner_pids(display: u32) -> Option<HashSet<i32>> {
    let (tx, rx) = mpsc::channel();
    // A hung X server must not stall the scan: query on a helper thread and stop waiting after
    // TIMEOUT. The thread ends on its own once the server answers or the connection breaks.
    thread::Builder::new()
        .name("which-way-x11".into())
        .spawn(move || {
            let _ = tx.send(query(display));
        })
        .ok()?;
    rx.recv_timeout(TIMEOUT).ok().flatten()
}

fn query(display: u32) -> Option<HashSet<i32>> {
    let (conn, screen_num) = x11rb::connect(Some(&format!(":{display}"))).ok()?;
    let root = conn.setup().roots.get(screen_num)?.root;
    let atom = |name: &[u8]| -> Option<u32> {
        Some(conn.intern_atom(false, name).ok()?.reply().ok()?.atom)
    };
    let client_list_atom = atom(b"_NET_CLIENT_LIST")?;
    let wm_pid_atom = atom(b"_NET_WM_PID")?;

    // Windows managed by the window manager (client windows, even when reparented into frames).
    let mut windows: Vec<Window> = conn
        .get_property(false, root, client_list_atom, AtomEnum::WINDOW, 0, u32::MAX)
        .ok()?
        .reply()
        .ok()
        .and_then(|r| r.value32().map(|v| v.collect()))
        .unwrap_or_default();

    // Plus every visible top-level window: override-redirect windows (menus, some fullscreen
    // games) and, without a window manager, unmanaged windows. Frames resolve to the window
    // manager's PID, which is harmless.
    let children = conn.query_tree(root).ok()?.reply().ok()?.children;
    let attr_cookies: Vec<_> = children
        .iter()
        .map(|&w| conn.get_window_attributes(w).ok().map(|c| (w, c)))
        .collect();
    for (w, cookie) in attr_cookies.into_iter().flatten() {
        if let Ok(attrs) = cookie.reply()
            && attrs.map_state == MapState::VIEWABLE
            && !windows.contains(&w)
        {
            windows.push(w);
        }
    }

    let has_xres = conn
        .extension_information(res::X11_EXTENSION_NAME)
        .ok()
        .flatten()
        .is_some();

    // Send all requests first, then collect replies: one round trip for the whole batch.
    let xres_cookies: Vec<_> = windows
        .iter()
        .map(|&w| {
            has_xres
                .then(|| {
                    res::ConnectionExt::res_query_client_ids(
                        &conn,
                        &[ClientIdSpec {
                            client: w,
                            mask: ClientIdMask::LOCAL_CLIENT_PID,
                        }],
                    )
                    .ok()
                })
                .flatten()
        })
        .collect();
    let pid_cookies: Vec<_> = windows
        .iter()
        .map(|&w| {
            conn.get_property(false, w, wm_pid_atom, AtomEnum::CARDINAL, 0, 1)
                .ok()
        })
        .collect();

    let mut pids = HashSet::new();
    for (xres, wm_pid) in xres_cookies.into_iter().zip(pid_cookies) {
        let from_xres = xres.and_then(|c| c.reply().ok()).and_then(|r| {
            r.ids
                .iter()
                .find(|id| id.spec.mask.contains(ClientIdMask::LOCAL_CLIENT_PID))
                .and_then(|id| id.value.first().copied())
        });
        let from_prop = wm_pid
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.value32().and_then(|mut v| v.next()));
        let pid = from_xres.or(from_prop).filter(|&p| p > 0)?;
        pids.insert(pid as i32);
    }
    Some(pids)
}

#[cfg(test)]
mod tests {
    /// Talks to the session's X server when there is one; skipped otherwise.
    #[test]
    fn live_query_if_x_is_running() {
        let Some(display) = std::env::var("DISPLAY")
            .ok()
            .and_then(|d| d.trim_start_matches(':').split('.').next()?.parse().ok())
        else {
            return;
        };
        // Must not hang, whatever the answer.
        let _ = super::window_owner_pids(display);
    }
}
