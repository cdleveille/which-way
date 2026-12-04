//! Best-effort compositor IPC: window titles and per-window X11/Wayland status.
//!
//! Supported: Hyprland and Sway, over their IPC sockets (no shelling out).
//! KDE/KWin and GNOME have no stable unprivileged interface that lists windows with PIDs and
//! XWayland status, so on those desktops the socket scan alone is used.

use std::collections::HashMap;
use std::env;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;

use crate::model::{Backend, Window};

const TIMEOUT: Duration = Duration::from_millis(500);

pub struct IpcWindows {
    pub compositor: &'static str,
    pub windows: HashMap<i32, Vec<Window>>,
}

/// Query whichever supported compositor this session runs under. Any failure returns `None`.
pub fn query() -> Option<IpcWindows> {
    if let Some(sig) = env::var_os("HYPRLAND_INSTANCE_SIGNATURE") {
        let json = hyprland_request(&sig.to_string_lossy(), "j/clients")?;
        return Some(IpcWindows {
            compositor: "Hyprland",
            windows: parse_hyprland_clients(&json),
        });
    }
    if let Some(sock) = env::var_os("SWAYSOCK") {
        let json = sway_get_tree(&PathBuf::from(sock))?;
        return Some(IpcWindows {
            compositor: "Sway",
            windows: parse_sway_tree(&json),
        });
    }
    None
}

fn connect(path: &PathBuf) -> Option<UnixStream> {
    let stream = UnixStream::connect(path).ok()?;
    stream.set_read_timeout(Some(TIMEOUT)).ok()?;
    stream.set_write_timeout(Some(TIMEOUT)).ok()?;
    Some(stream)
}

fn hyprland_request(signature: &str, request: &str) -> Option<Value> {
    let mut candidates = Vec::new();
    if let Some(rt) = env::var_os("XDG_RUNTIME_DIR") {
        candidates.push(
            PathBuf::from(rt)
                .join("hypr")
                .join(signature)
                .join(".socket.sock"),
        );
    }
    candidates.push(
        PathBuf::from("/tmp/hypr")
            .join(signature)
            .join(".socket.sock"),
    );
    let mut stream = candidates.iter().find_map(connect)?;
    stream.write_all(request.as_bytes()).ok()?;
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).ok()?;
    serde_json::from_slice(&buf).ok()
}

/// Parse `hyprctl clients -j` output.
pub fn parse_hyprland_clients(json: &Value) -> HashMap<i32, Vec<Window>> {
    let mut out: HashMap<i32, Vec<Window>> = HashMap::new();
    for c in json.as_array().into_iter().flatten() {
        let Some(pid) = c["pid"].as_i64().filter(|&p| p > 0) else {
            continue;
        };
        let backend = if c["xwayland"].as_bool().unwrap_or(false) {
            Backend::X11
        } else {
            Backend::Wayland
        };
        out.entry(pid as i32).or_default().push(Window {
            title: c["title"].as_str().unwrap_or_default().to_string(),
            backend,
        });
    }
    out
}

const I3_MAGIC: &[u8] = b"i3-ipc";
const GET_TREE: u32 = 4;

fn sway_get_tree(path: &PathBuf) -> Option<Value> {
    let mut stream = connect(path)?;
    let mut msg = Vec::with_capacity(14);
    msg.extend_from_slice(I3_MAGIC);
    msg.extend_from_slice(&0u32.to_ne_bytes());
    msg.extend_from_slice(&GET_TREE.to_ne_bytes());
    stream.write_all(&msg).ok()?;

    let mut header = [0u8; 14];
    stream.read_exact(&mut header).ok()?;
    if &header[..6] != I3_MAGIC {
        return None;
    }
    let len = u32::from_ne_bytes(header[6..10].try_into().ok()?) as usize;
    let mut body = vec![0; len];
    stream.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

/// Parse `swaymsg -t get_tree` output: every node with a `pid` and a `shell`.
pub fn parse_sway_tree(json: &Value) -> HashMap<i32, Vec<Window>> {
    let mut out: HashMap<i32, Vec<Window>> = HashMap::new();
    let mut stack = vec![json];
    while let Some(node) = stack.pop() {
        if let (Some(pid), Some(shell)) = (node["pid"].as_i64(), node["shell"].as_str())
            && pid > 0
        {
            let backend = if shell == "xwayland" {
                Backend::X11
            } else {
                Backend::Wayland
            };
            out.entry(pid as i32).or_default().push(Window {
                title: node["name"].as_str().unwrap_or_default().to_string(),
                backend,
            });
        }
        for key in ["nodes", "floating_nodes"] {
            stack.extend(node[key].as_array().into_iter().flatten());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hyprland() {
        let j = json!([
            {"pid": 100, "title": "Konsole", "xwayland": false},
            {"pid": 200, "title": "Cyberpunk 2077", "xwayland": true},
            {"pid": -1, "title": "ghost", "xwayland": false}
        ]);
        let w = parse_hyprland_clients(&j);
        assert_eq!(w.len(), 2);
        assert_eq!(w[&100][0].backend, Backend::Wayland);
        assert_eq!(w[&200][0].backend, Backend::X11);
        assert_eq!(w[&200][0].title, "Cyberpunk 2077");
    }

    #[test]
    fn sway() {
        let j = json!({
            "type": "root",
            "nodes": [{
                "type": "output",
                "nodes": [{
                    "type": "workspace",
                    "nodes": [{"type": "con", "pid": 10, "name": "foot", "shell": "xdg_shell"}],
                    "floating_nodes": [{"type": "floating_con", "pid": 20, "name": "xeyes", "shell": "xwayland"}]
                }]
            }]
        });
        let w = parse_sway_tree(&j);
        assert_eq!(w[&10][0].backend, Backend::Wayland);
        assert_eq!(w[&20][0].backend, Backend::X11);
        assert_eq!(w[&20][0].title, "xeyes");
    }
}
