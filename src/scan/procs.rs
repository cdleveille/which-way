//! `/proc` walking: socket inode → PID map, plus per-process details.
//!
//! Every per-PID error is treated as "skip": processes come and go during a scan.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;

use super::classify::RELEVANT_ENV;
use crate::model::Backend;

/// Minimal info about every process of the current user.
#[derive(Debug, Clone)]
pub struct ProcEntry {
    pub pid: i32,
    pub ppid: i32,
    pub comm: String,
    pub socket_inodes: Vec<u64>,
}

#[derive(Debug, Default)]
pub struct ProcTable {
    pub entries: HashMap<i32, ProcEntry>,
    /// Socket inode → PIDs holding an fd to it (several after `fork`).
    pub inode_owners: HashMap<u64, Vec<i32>>,
    /// Processes of the current user that were looked at.
    pub scanned: usize,
    /// Processes of the current user whose fd table could not be read (non-dumpable processes
    /// such as KWin, or sandboxes in other user namespaces).
    pub uninspectable: usize,
}

impl ProcTable {
    pub fn comm(&self, pid: i32) -> Option<&str> {
        self.entries.get(&pid).map(|e| e.comm.as_str())
    }

    pub fn ppid(&self, pid: i32) -> Option<i32> {
        self.entries.get(&pid).map(|e| e.ppid)
    }
}

/// Parse an fd link target such as `socket:[12345]`.
pub fn parse_socket_link(target: &str) -> Option<u64> {
    target
        .strip_prefix("socket:[")?
        .strip_suffix(']')?
        .parse()
        .ok()
}

fn socket_inodes(pid: i32) -> io::Result<Vec<u64>> {
    let mut inodes = Vec::new();
    for entry in fs::read_dir(format!("/proc/{pid}/fd"))? {
        let Ok(entry) = entry else { continue };
        let Ok(target) = fs::read_link(entry.path()) else {
            continue;
        };
        if let Some(inode) = target.to_str().and_then(parse_socket_link) {
            inodes.push(inode);
        }
    }
    Ok(inodes)
}

/// Current effective UID, read from `/proc/self` (avoids `unsafe` libc calls).
fn current_uid() -> Option<u32> {
    fs::metadata("/proc/self").ok().map(|m| m.uid())
}

/// Walk `/proc` once. Only the current user's processes are considered: other users' clients
/// can't normally reach this session's display, and their fds are unreadable anyway.
pub fn walk() -> ProcTable {
    let mut table = ProcTable::default();
    let uid = current_uid();
    let Ok(all) = procfs::process::all_processes() else {
        return table;
    };
    for process in all.flatten() {
        if uid.is_some() && process.uid().ok() != uid {
            continue;
        }
        let Ok(stat) = process.stat() else { continue };
        table.scanned += 1;
        let socket_inodes = match socket_inodes(process.pid) {
            Ok(v) => v,
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                table.uninspectable += 1;
                Vec::new()
            }
            Err(_) => Vec::new(),
        };
        for &inode in &socket_inodes {
            table
                .inode_owners
                .entry(inode)
                .or_default()
                .push(process.pid);
        }
        table.entries.insert(
            process.pid,
            ProcEntry {
                pid: process.pid,
                ppid: stat.ppid,
                comm: stat.comm,
                socket_inodes,
            },
        );
    }
    for owners in table.inode_owners.values_mut() {
        owners.sort_unstable();
    }
    table
}

/// Details read only for display clients.
#[derive(Debug, Clone, Default)]
pub struct ProcDetails {
    pub cmdline: Vec<String>,
    /// The variables from [`RELEVANT_ENV`] that are set, in that order.
    pub relevant_env: Vec<(String, String)>,
    pub exe: Option<String>,
}

/// Keep only the [`RELEVANT_ENV`] variables from raw `/proc/<pid>/environ` bytes.
pub fn parse_environ(raw: &[u8]) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = raw
        .split(|&b| b == 0)
        .filter_map(|kv| {
            let kv = std::str::from_utf8(kv).ok()?;
            let (k, v) = kv.split_once('=')?;
            RELEVANT_ENV
                .contains(&k)
                .then(|| (k.to_string(), v.to_string()))
        })
        .collect();
    found.sort_by_key(|(k, _)| RELEVANT_ENV.iter().position(|r| r == k));
    found.dedup_by(|a, b| a.0 == b.0);
    found
}

/// Read cmdline, the relevant env vars and the exe path. Missing pieces stay empty: `environ`
/// and `exe` are unreadable for some processes, and the process may have exited.
pub fn details(pid: i32) -> ProcDetails {
    let cmdline = fs::read(format!("/proc/{pid}/cmdline"))
        .map(|raw| {
            raw.split(|&b| b == 0)
                .filter(|a| !a.is_empty())
                .map(|a| String::from_utf8_lossy(a).into_owned())
                .collect()
        })
        .unwrap_or_default();
    let relevant_env = fs::read(format!("/proc/{pid}/environ"))
        .map(|raw| parse_environ(&raw))
        .unwrap_or_default();
    let exe = fs::read_link(format!("/proc/{pid}/exe"))
        .ok()
        .map(|p| p.to_string_lossy().into_owned());
    ProcDetails {
        cmdline,
        relevant_env,
        exe,
    }
}

/// Which Wine display driver a process has loaded, from the text of `/proc/<pid>/maps`.
/// `winewayland.so` → Wayland, `winex11.so` → X11 (older Wine names them `*.drv.so`).
/// Both or neither loaded → `None`.
pub fn parse_wine_driver(maps: &str) -> Option<Backend> {
    let (mut wayland, mut x11) = (false, false);
    for file in mapped_files(maps) {
        wayland |= file.starts_with("winewayland.");
        x11 |= file.starts_with("winex11.");
    }
    match (wayland, x11) {
        (true, false) => Some(Backend::Wayland),
        (false, true) => Some(Backend::X11),
        _ => None,
    }
}

/// File names of the shared objects in `/proc/<pid>/maps` text.
fn mapped_files(maps: &str) -> impl Iterator<Item = &str> {
    // The path is the last column and may contain spaces ("Proton-GE Latest"); the columns
    // before it never contain '/'.
    maps.lines()
        .filter_map(|line| line.find('/').map(|i| &line[i..]))
        .map(|path| path.rsplit('/').next().unwrap_or(path))
        .filter(|file| file.contains(".so"))
}

/// SDL major version a process loaded: `libSDL3.so*` → 3, `libSDL2*.so*` → 2. If both are
/// loaded (sdl2-compat runs SDL2 apps on top of SDL3), the app uses the SDL2 API → 2.
pub fn parse_sdl_major(maps: &str) -> Option<u8> {
    let (mut sdl2, mut sdl3) = (false, false);
    for file in mapped_files(maps) {
        sdl2 |= file.starts_with("libSDL2");
        sdl3 |= file.starts_with("libSDL3");
    }
    if sdl2 {
        Some(2)
    } else if sdl3 {
        Some(3)
    } else {
        None
    }
}

/// Raw `/proc/<pid>/maps`, if readable.
pub fn read_maps(pid: i32) -> Option<String> {
    fs::read_to_string(format!("/proc/{pid}/maps")).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_links() {
        assert_eq!(parse_socket_link("socket:[12345]"), Some(12345));
        assert_eq!(parse_socket_link("pipe:[12345]"), None);
        assert_eq!(parse_socket_link("/dev/null"), None);
        assert_eq!(parse_socket_link("socket:[]"), None);
        assert_eq!(parse_socket_link("anon_inode:[eventfd]"), None);
    }

    #[test]
    fn environ_fixture() {
        let raw = b"HOME=/home/u\0DISPLAY=:0\0WAYLAND_DISPLAY=wayland-0\0\
SteamAppId=1091500\0PROTON_ENABLE_WAYLAND=1\0PATH=/usr/bin\0BROKEN\0SDL_VIDEODRIVER=\0";
        let env = parse_environ(raw);
        let keys: Vec<&str> = env.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            keys,
            [
                "PROTON_ENABLE_WAYLAND",
                "SDL_VIDEODRIVER",
                "WAYLAND_DISPLAY",
                "DISPLAY",
                "SteamAppId"
            ]
        );
        assert_eq!(env[0].1, "1");
    }

    #[test]
    fn wine_driver_from_maps() {
        let wayland = "\
7f0000000000-7f0000001000 r--p 00000000 00:1f 123                        /home/u/compatibilitytools.d/Proton-GE Latest/files/lib/wine/x86_64-unix/winewayland.so
7f0000002000-7f0000003000 r--p 00000000 00:1f 124 /usr/lib/libX11.so.6.4.0
7f0000004000-7f0000005000 r--p 00000000 00:1f 125 /home/u/.steam/ubuntu12_64/gameoverlayrenderer.so
7f0000006000-7f0000007000 rw-p 00000000 00:00 0 [heap]
7f0000008000-7f0000009000 rw-p 00000000 00:00 0
";
        assert_eq!(parse_wine_driver(wayland), Some(Backend::Wayland));
        let x11 = "7f0-7f1 r--p 0 00:1f 1 /opt/wine/lib/wine/x86_64-unix/winex11.drv.so\n";
        assert_eq!(parse_wine_driver(x11), Some(Backend::X11));
        let both = format!("{wayland}{x11}");
        assert_eq!(parse_wine_driver(&both), None);
        assert_eq!(
            parse_wine_driver("7f0-7f1 r--p 0 00:1f 1 /usr/bin/konsole\n"),
            None
        );
        // A file that merely mentions the name isn't the driver.
        assert_eq!(
            parse_wine_driver("7f0-7f1 r--p 0 00:1f 1 /tmp/my-winewayland-notes.txt\n"),
            None
        );
    }

    #[test]
    fn sdl_major_from_maps() {
        let sdl3 = "7f0-7f1 r--p 0 00:1f 1 /games/Counter-Strike Global Offensive/game/bin/linuxsteamrt64/libSDL3.so.0\n";
        assert_eq!(parse_sdl_major(sdl3), Some(3));
        let sdl2 = "7f0-7f1 r--p 0 00:1f 1 /usr/lib/libSDL2-2.0.so.0.3200.0\n";
        assert_eq!(parse_sdl_major(sdl2), Some(2));
        assert_eq!(parse_sdl_major(&format!("{sdl2}{sdl3}")), Some(2));
        assert_eq!(
            parse_sdl_major("7f0-7f1 r--p 0 00:1f 1 /usr/bin/konsole\n"),
            None
        );
    }

    #[test]
    fn walk_sees_self() {
        let table = walk();
        let me = std::process::id() as i32;
        assert!(table.entries.contains_key(&me));
        assert!(table.scanned > 0);
    }
}
