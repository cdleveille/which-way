//! Find display clients by following Unix socket peers.
//!
//! 1. `/proc/<pid>/fd/*` gives socket inode → PID.
//! 2. sock_diag gives every Unix socket's bound name and peer inode.
//! 3. For a client socket (no name of its own), the peer's name is the server's listening path,
//!    e.g. `/run/user/1000/wayland-0` or `@/tmp/.X11-unix/X0`.

pub mod classify;
pub mod procs;
pub mod sockdiag;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::Instant;

use anyhow::Context;

use crate::compositor;
use crate::model::{Backend, ClientInfo, Connection, DisplayServer, ScanResult, Window};
use crate::xwindows;
use procs::ProcTable;
use sockdiag::UnixSock;

#[derive(Debug, Clone, Copy)]
pub struct ScanOptions {
    /// Ask the compositor (Hyprland, Sway) for window titles and X11/Wayland per window.
    pub use_ipc: bool,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self { use_ipc: true }
    }
}

/// Scan the system once. Results are sorted by PID and include display servers (see
/// [`crate::model::ScanFilter`]). The calling process is always left out.
pub fn scan(opts: ScanOptions) -> anyhow::Result<ScanResult> {
    let start = Instant::now();
    let socks = sockdiag::dump().context("sock_diag dump of Unix sockets failed")?;
    let table = procs::walk();
    let ipc = if opts.use_ipc {
        compositor::query()
    } else {
        None
    };

    let mut clients = build_clients(&socks, &table);
    settle_mixed_by_x11_windows(&mut clients, xwindows::window_owner_pids);
    if let Some(ipc) = &ipc {
        merge_ipc(&mut clients, &ipc.windows, &table);
    }
    let me = std::process::id() as i32;
    clients.retain(|c| c.pid != me);
    clients.sort_by_key(|c| c.pid);

    Ok(ScanResult {
        clients,
        display_servers: display_servers(&socks, &table),
        processes_scanned: table.scanned,
        uninspectable: table.uninspectable,
        compositor_ipc: ipc.map(|i| i.compositor.to_string()),
        elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
    })
}

/// Listening display sockets, with their owner when readable.
fn display_servers(socks: &[UnixSock], table: &ProcTable) -> Vec<DisplayServer> {
    let mut out: Vec<DisplayServer> = socks
        .iter()
        .filter(|s| s.peer.is_none())
        .filter_map(|s| {
            let name = s.name.as_deref()?;
            classify::is_display_server_socket(name).then(|| {
                let pid = table
                    .inode_owners
                    .get(&s.inode)
                    .and_then(|o| o.first().copied());
                DisplayServer {
                    socket: name.to_string(),
                    pid,
                    comm: pid.and_then(|p| table.comm(p)).map(str::to_string),
                }
            })
        })
        .collect();
    out.sort_by(|a, b| a.socket.cmp(&b.socket));
    out.dedup_by(|a, b| a.socket == b.socket);
    out
}

/// Pair sockets with processes and classify. Separate from I/O-heavy parts for clarity.
fn build_clients(socks: &[UnixSock], table: &ProcTable) -> Vec<ClientInfo> {
    let by_inode: HashMap<u64, &UnixSock> = socks.iter().map(|s| (s.inode, s)).collect();
    // Client socket inode → the server-side socket it is connected to. Built from the server
    // side, so it also covers clients whose own socket is missing from the dump because it lives
    // in another network namespace (e.g. a Flatpak app without network access).
    let server_of: HashMap<u64, &UnixSock> = socks
        .iter()
        .filter(|s| {
            s.name
                .as_deref()
                .is_some_and(|n| classify::classify_server_name(n).is_some())
        })
        .filter_map(|s| Some((s.peer?, s)))
        .collect();

    // Processes holding a display server socket (listening or accepted) are servers.
    let server_pids: HashSet<i32> = socks
        .iter()
        .filter(|s| {
            s.name
                .as_deref()
                .is_some_and(classify::is_display_server_socket)
        })
        .filter_map(|s| table.inode_owners.get(&s.inode))
        .flatten()
        .copied()
        .collect();

    let mut clients = Vec::new();
    for entry in table.entries.values() {
        let connections = connections_for(entry, &by_inode, &server_of, table);
        if connections.is_empty() {
            continue;
        }
        let socket_actual = classify::combine(connections.iter().map(|c| c.kind));
        let is_server =
            server_pids.contains(&entry.pid) || classify::is_display_server_comm(&entry.comm);
        clients.push(make_client(
            entry.pid,
            entry.ppid,
            &entry.comm,
            connections,
            socket_actual,
            is_server,
        ));
    }
    clients
}

fn connections_for(
    entry: &procs::ProcEntry,
    by_inode: &HashMap<u64, &UnixSock>,
    server_of: &HashMap<u64, &UnixSock>,
    table: &ProcTable,
) -> Vec<Connection> {
    let mut out = Vec::new();
    for &inode in &entry.socket_inodes {
        // A socket with its own name is a server-side (listening/accepted) socket.
        if by_inode.get(&inode).is_some_and(|s| s.name.is_some()) {
            continue;
        }
        let Some(peer) = server_of.get(&inode) else {
            continue;
        };
        let Some(server_name) = peer.name.as_deref() else {
            continue;
        };
        let Some(mut kind) = classify::classify_server_name(server_name) else {
            continue;
        };
        let server_pid = table
            .inode_owners
            .get(&peer.inode)
            .and_then(|o| o.first().copied());
        let server_comm = server_pid.and_then(|p| table.comm(p));
        let server_parent_comm = server_pid
            .and_then(|p| table.ppid(p))
            .and_then(|pp| table.comm(pp));
        if kind != Backend::GamescopeNested
            && classify::is_gamescope_server(server_comm, server_parent_comm)
        {
            kind = Backend::GamescopeNested;
        }
        if out.iter().any(|c: &Connection| c.client_inode == inode) {
            continue;
        }
        out.push(Connection {
            client_inode: inode,
            server_inode: peer.inode,
            server_name: server_name.to_string(),
            kind,
            server_pid,
            server_comm: server_comm.map(str::to_string),
        });
    }
    out.sort_by(|a, b| a.server_name.cmp(&b.server_name));
    out
}

fn make_client(
    pid: i32,
    ppid: i32,
    comm: &str,
    connections: Vec<Connection>,
    socket_actual: Option<Backend>,
    is_display_server: bool,
) -> ClientInfo {
    let details = procs::details(pid);
    let (name, is_wine) = classify::display_name(comm, &details.cmdline, details.exe.as_deref());
    let env = &details.relevant_env;
    let has_sdl_var = env
        .iter()
        .any(|(k, _)| k == "SDL_VIDEODRIVER" || k == "SDL_VIDEO_DRIVER");
    // Loaded libraries tell which Wine display driver and which SDL version are in use. Only
    // read when one of them matters.
    let maps = if is_wine || has_sdl_var {
        procs::read_maps(pid)
    } else {
        None
    };
    let sdl_major = maps
        .as_deref()
        .filter(|_| has_sdl_var)
        .and_then(procs::parse_sdl_major);
    let requested = classify::requested_backend(env, sdl_major);
    let notes = classify::env_notes(env, sdl_major);
    let steam_app_id = classify::steam_app_id(&details.relevant_env);
    let servers: BTreeSet<String> = connections
        .iter()
        .map(|c| classify::short_name(&c.server_name).to_string())
        .collect();
    // A Wine process's display driver says which connection carries its windows. It only
    // settles an ambiguous socket result: extra connections from the Steam overlay or other
    // libraries loaded into the game make sockets say Mixed.
    let wine_driver = maps
        .as_deref()
        .filter(|_| is_wine)
        .and_then(procs::parse_wine_driver);
    // Callers without socket results (IPC-only) fill in `actual` afterwards.
    let actual = match (socket_actual, wine_driver) {
        (Some(Backend::Mixed) | None, Some(driver)) => driver,
        (Some(s), _) => s,
        (None, None) => Backend::Mixed,
    };
    let mut client = ClientInfo {
        pid,
        ppid,
        name,
        cmdline: details.cmdline,
        actual,
        socket_actual,
        servers: servers.into_iter().collect(),
        requested: requested.as_ref().map(|r| r.0),
        requested_via: requested.map(|r| r.1),
        steam_app_id,
        game_name: steam_app_id.and_then(crate::steam::game_name),
        relevant_env: details.relevant_env,
        is_wine,
        wine_driver,
        owns_x11_window: None,
        sdl_major,
        notes,
        is_display_server,
        mismatch: false,
        connections,
        windows: Vec::new(),
    };
    client.mismatch = classify::is_mismatch(client.requested, client.actual);
    client
}

/// A Mixed client that owns no visible X11 window shows its windows over Wayland: report
/// Wayland. Clients that do own an X11 window stay Mixed (they may have windows on both).
/// `owner_pids(display)` returns the PIDs owning X11 windows on that display, or `None` if
/// unknown; the X server is only asked when there is a Mixed client, so it is already running.
fn settle_mixed_by_x11_windows(
    clients: &mut [ClientInfo],
    mut owner_pids: impl FnMut(u32) -> Option<HashSet<i32>>,
) {
    let mut cache: HashMap<u32, Option<HashSet<i32>>> = HashMap::new();
    for c in clients.iter_mut().filter(|c| c.actual == Backend::Mixed) {
        let displays: BTreeSet<u32> = c
            .connections
            .iter()
            .filter(|conn| conn.kind == Backend::X11)
            .filter_map(|conn| classify::x_display_number(&conn.server_name))
            .collect();
        if displays.is_empty() {
            continue;
        }
        let mut owns = Some(false);
        for d in displays {
            match cache.entry(d).or_insert_with(|| owner_pids(d)) {
                Some(pids) if pids.contains(&c.pid) => owns = Some(true),
                Some(_) => {}
                None => {
                    owns = None;
                    break;
                }
            }
        }
        c.owns_x11_window = owns;
        if owns == Some(false) {
            c.actual = Backend::Wayland;
            c.mismatch = classify::is_mismatch(c.requested, c.actual);
        }
    }
}

/// Attach compositor windows. IPC is preferred for the window's backend; the socket result is
/// kept in `socket_actual`. Windows whose PID had no visible socket (e.g. a socketpair
/// connection, or a sandbox in another network namespace) are added as clients.
fn merge_ipc(
    clients: &mut Vec<ClientInfo>,
    windows: &HashMap<i32, Vec<Window>>,
    table: &ProcTable,
) {
    for (&pid, wins) in windows {
        let Some(ipc_backend) = classify::combine(wins.iter().map(|w| w.backend)) else {
            continue;
        };
        let idx = match clients.iter().position(|c| c.pid == pid) {
            Some(i) => i,
            None => {
                let Some(entry) = table.entries.get(&pid) else {
                    continue;
                };
                clients.push(make_client(
                    pid,
                    entry.ppid,
                    &entry.comm,
                    Vec::new(),
                    None,
                    false,
                ));
                clients.len() - 1
            }
        };
        let client = &mut clients[idx];
        client.windows = wins.clone();
        if client.actual != Backend::GamescopeNested {
            client.actual = ipc_backend;
        }
        client.mismatch = classify::is_mismatch(client.requested, client.actual);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use procs::ProcEntry;

    fn sock(inode: u64, name: Option<&str>, peer: Option<u64>) -> UnixSock {
        UnixSock {
            inode,
            name: name.map(str::to_string),
            peer,
        }
    }

    fn entry(pid: i32, ppid: i32, comm: &str, socks: &[u64]) -> ProcEntry {
        ProcEntry {
            pid,
            ppid,
            comm: comm.into(),
            socket_inodes: socks.to_vec(),
        }
    }

    fn table(entries: Vec<ProcEntry>) -> ProcTable {
        let mut t = ProcTable::default();
        for e in entries {
            for &i in &e.socket_inodes {
                t.inode_owners.entry(i).or_default().push(e.pid);
            }
            t.entries.insert(e.pid, e);
        }
        t
    }

    /// PIDs above `pid_max` so `procs::details` finds nothing and the test stays pure.
    const BASE: i32 = 1 << 30;

    #[test]
    fn follows_peers_and_attributes_gamescope() {
        let socks = vec![
            // Desktop Xwayland: listening + accepted socket for client A.
            sock(10, Some("@/tmp/.X11-unix/X0"), None),
            sock(11, Some("@/tmp/.X11-unix/X0"), Some(101)),
            sock(101, None, Some(11)),
            // Compositor (unreadable fds): accepted socket for client B.
            sock(20, Some("/run/user/1000/wayland-0"), Some(201)),
            sock(201, None, Some(20)),
            // Gamescope's nested Xwayland on X1, client C.
            sock(30, Some("@/tmp/.X11-unix/X1"), Some(301)),
            sock(301, None, Some(30)),
            // Client D: both.
            sock(21, Some("/run/user/1000/wayland-0"), Some(401)),
            sock(401, None, Some(21)),
            sock(12, Some("@/tmp/.X11-unix/X0"), Some(402)),
            sock(402, None, Some(12)),
            // Client E's socket is in another netns: only the server side is visible.
            sock(22, Some("/run/user/1000/wayland-0"), Some(601)),
            // Unrelated: dbus.
            sock(50, Some("/run/user/1000/bus"), Some(501)),
            sock(501, None, Some(50)),
        ];
        let t = table(vec![
            entry(BASE + 1, 1, "Xwayland", &[10, 11, 12]),
            entry(BASE + 2, 1, "gamescope", &[]),
            entry(BASE + 3, BASE + 2, "Xwayland", &[30]),
            entry(BASE + 10, 1, "xeyes", &[101]),
            entry(BASE + 11, 1, "konsole", &[201, 501]),
            entry(BASE + 12, 1, "game", &[301]),
            entry(BASE + 13, 1, "wine-thing", &[401, 402]),
            entry(BASE + 14, 1, "dbus-only", &[501]),
            entry(BASE + 15, 1, "flatpak-app", &[601]),
        ]);
        let mut clients = build_clients(&socks, &t);
        clients.sort_by_key(|c| c.pid);
        let got: Vec<(&str, Backend, bool)> = clients
            .iter()
            .map(|c| (c.name.as_str(), c.actual, c.is_display_server))
            .collect();
        assert_eq!(
            got,
            vec![
                ("xeyes", Backend::X11, false),
                ("konsole", Backend::Wayland, false),
                ("game", Backend::GamescopeNested, false),
                ("wine-thing", Backend::Mixed, false),
                ("flatpak-app", Backend::Wayland, false),
            ]
        );
        let xeyes = &clients[0];
        assert_eq!(xeyes.servers, vec!["X0"]);
        assert_eq!(xeyes.connections[0].server_pid, Some(BASE + 1));
        assert_eq!(clients[3].servers, vec!["X0", "wayland-0"]);
    }

    #[test]
    fn mixed_without_x11_window_is_wayland() {
        let socks = vec![
            sock(20, Some("/run/user/1000/wayland-0"), Some(201)),
            sock(201, None, Some(20)),
            sock(12, Some("@/tmp/.X11-unix/X0"), Some(202)),
            sock(202, None, Some(12)),
            sock(21, Some("/run/user/1000/wayland-0"), Some(301)),
            sock(301, None, Some(21)),
            sock(13, Some("@/tmp/.X11-unix/X0"), Some(302)),
            sock(302, None, Some(13)),
        ];
        let t = table(vec![
            entry(BASE + 1, 1, "game", &[201, 202]),
            entry(BASE + 2, 1, "x11-window-app", &[301, 302]),
        ]);
        let mut clients = build_clients(&socks, &t);
        clients.sort_by_key(|c| c.pid);
        let mut asked = Vec::new();
        settle_mixed_by_x11_windows(&mut clients, |d| {
            asked.push(d);
            Some(HashSet::from([BASE + 2]))
        });
        assert_eq!(asked, [0], "one query per display");
        assert_eq!(clients[0].actual, Backend::Wayland);
        assert_eq!(clients[0].socket_actual, Some(Backend::Mixed));
        assert_eq!(clients[0].owns_x11_window, Some(false));
        assert_eq!(clients[1].actual, Backend::Mixed);
        assert_eq!(clients[1].owns_x11_window, Some(true));

        // Unknown (e.g. a window without an owner): leave Mixed alone.
        let mut clients = build_clients(&socks, &t);
        settle_mixed_by_x11_windows(&mut clients, |_| None);
        assert!(clients.iter().all(|c| c.actual == Backend::Mixed));
        assert!(clients.iter().all(|c| c.owns_x11_window.is_none()));
    }

    #[test]
    fn ipc_overrides_mixed_and_adds_missing() {
        let socks = vec![
            sock(20, Some("/run/user/1000/wayland-0"), Some(201)),
            sock(201, None, Some(20)),
            sock(12, Some("@/tmp/.X11-unix/X0"), Some(202)),
            sock(202, None, Some(12)),
        ];
        let t = table(vec![
            entry(BASE + 1, 1, "mixed-app", &[201, 202]),
            entry(BASE + 2, 1, "sandboxed", &[]),
        ]);
        let mut clients = build_clients(&socks, &t);
        assert_eq!(clients[0].actual, Backend::Mixed);
        let windows = HashMap::from([
            (
                BASE + 1,
                vec![Window {
                    title: "Main".into(),
                    backend: Backend::Wayland,
                }],
            ),
            (
                BASE + 2,
                vec![Window {
                    title: "Sandboxed".into(),
                    backend: Backend::X11,
                }],
            ),
        ]);
        merge_ipc(&mut clients, &windows, &t);
        clients.sort_by_key(|c| c.pid);
        assert_eq!(clients[0].actual, Backend::Wayland);
        assert_eq!(clients[0].socket_actual, Some(Backend::Mixed));
        assert_eq!(clients[0].title(), "Main");
        assert_eq!(clients[1].actual, Backend::X11);
        assert_eq!(clients[1].socket_actual, None);
    }

    /// Spawns real clients if they are installed. Run with `cargo test -- --ignored`.
    #[test]
    #[ignore = "opens windows on the current desktop"]
    fn live_clients() {
        use std::process::{Command, Stdio};
        use std::time::Duration;

        let which = |bin: &str| {
            std::env::var_os("PATH")
                .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(bin).is_file()))
        };
        let mut cases = Vec::new();
        if which("xeyes") {
            cases.push((Command::new("xeyes"), Backend::X11));
        }
        if let Some(bin) = ["foot", "weston-terminal", "konsole"]
            .iter()
            .find(|b| which(b))
        {
            let mut cmd = Command::new(bin);
            if *bin == "konsole" {
                cmd.arg("--separate");
            }
            cmd.env_remove("DISPLAY");
            cases.push((cmd, Backend::Wayland));
        }
        assert!(!cases.is_empty(), "no test clients installed");

        let mut children = Vec::new();
        for (mut cmd, want) in cases {
            let child = cmd
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            children.push((child, want));
        }
        std::thread::sleep(Duration::from_secs(2));
        let result = scan(ScanOptions { use_ipc: false }).unwrap();
        for (child, want) in &mut children {
            let pid = child.id() as i32;
            let found = result.clients.iter().find(|c| c.pid == pid);
            let _ = child.kill();
            let _ = child.wait();
            let found = found.unwrap_or_else(|| panic!("pid {pid} not found"));
            assert_eq!(found.socket_actual, Some(*want), "{}", found.name);
        }
    }
}
