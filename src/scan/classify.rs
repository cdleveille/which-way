//! Pure classification helpers. No I/O here, so everything is unit-testable.

use crate::model::Backend;

/// Environment variables collected for the "requested" column.
pub const RELEVANT_ENV: &[&str] = &[
    "PROTON_ENABLE_WAYLAND",
    "SDL_VIDEO_DRIVER",
    "SDL_VIDEODRIVER",
    "WAYLAND_DISPLAY",
    "DISPLAY",
    "GDK_BACKEND",
    "QT_QPA_PLATFORM",
    "ELECTRON_OZONE_PLATFORM_HINT",
    "MOZ_ENABLE_WAYLAND",
    "SteamAppId",
    "SteamGameId",
];

/// Last path component of a socket name, without the abstract-socket `@` marker.
pub fn short_name(name: &str) -> &str {
    let name = name.strip_prefix('@').unwrap_or(name);
    name.rsplit('/').next().unwrap_or(name)
}

/// X display number of an X11 server socket name: `@/tmp/.X11-unix/X0` → 0.
pub fn x_display_number(name: &str) -> Option<u32> {
    if !name.contains(".X11-unix/X") {
        return None;
    }
    short_name(name).strip_prefix('X')?.parse().ok()
}

/// Classify a server socket name (as reported by sock_diag) into a display backend.
///
/// * `wayland-*` (including proxies such as Firefox's `wayland-proxy-<pid>`) → Wayland
/// * `gamescope-*` → gamescope's own Wayland socket
/// * anything under `.X11-unix/X` (path or abstract) → X11
/// * everything else → not a display socket
pub fn classify_server_name(name: &str) -> Option<Backend> {
    let short = short_name(name);
    if name.contains(".X11-unix/X") {
        Some(Backend::X11)
    } else if short.starts_with("gamescope-") {
        Some(Backend::GamescopeNested)
    } else if short.starts_with("wayland-") && !short.ends_with(".lock") {
        Some(Backend::Wayland)
    } else {
        None
    }
}

/// True for a socket name that a real display server listens on (`wayland-N`, `gamescope-N`,
/// `.X11-unix/XN`). Proxy sockets such as `wayland-proxy-<pid>` don't count: Firefox is not a
/// compositor.
pub fn is_display_server_socket(name: &str) -> bool {
    let short = short_name(name);
    let numbered = |prefix: &str| {
        short
            .strip_prefix(prefix)
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    numbered("wayland-") || numbered("gamescope-") || (name.contains(".X11-unix/") && numbered("X"))
}

/// Process names of known compositors and X servers, used when their sockets can't be read
/// (KWin, for example, is not dumpable so its fds are hidden from the user).
pub fn is_display_server_comm(comm: &str) -> bool {
    matches!(
        comm,
        "Xwayland"
            | "kwin_wayland"
            | "kwin_wayland_wr"
            | "gnome-shell"
            | "mutter"
            | "Hyprland"
            | "sway"
            | "weston"
            | "labwc"
            | "niri"
            | "wayfire"
            | "river"
            | "cosmic-comp"
    ) || comm.starts_with("gamescope")
}

/// Whether an X11 connection to a server with this `comm` (and parent `comm`) is gamescope's
/// nested Xwayland rather than the desktop's.
pub fn is_gamescope_server(server_comm: Option<&str>, server_parent_comm: Option<&str>) -> bool {
    let is_gs = |c: Option<&str>| c.is_some_and(|c| c.starts_with("gamescope"));
    is_gs(server_comm) || (server_comm == Some("Xwayland") && is_gs(server_parent_comm))
}

/// Combine the kinds of all of a process's display connections into one answer.
pub fn combine(kinds: impl IntoIterator<Item = Backend>) -> Option<Backend> {
    let mut result: Option<Backend> = None;
    for k in kinds {
        result = Some(match result {
            None => k,
            Some(prev) if prev == k => k,
            Some(_) => Backend::Mixed,
        });
    }
    result
}

fn env<'a>(vars: &'a [(String, String)], key: &str) -> Option<&'a str> {
    vars.iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.trim())
        .filter(|v| !v.is_empty())
}

/// First entry of a list such as `wayland,x11` or `wayland;xcb`.
fn first_entry(v: &str) -> &str {
    v.split([',', ';', ' ']).next().unwrap_or(v).trim()
}

fn toolkit_backend(value: &str) -> Option<Backend> {
    let first = first_entry(value).to_ascii_lowercase();
    if first.starts_with("wayland") {
        Some(Backend::Wayland)
    } else if first == "x11" || first == "xcb" {
        Some(Backend::X11)
    } else {
        None
    }
}

/// The SDL video-driver variables a process with this SDL major version reads, in priority
/// order. SDL3 renamed `SDL_VIDEODRIVER` to `SDL_VIDEO_DRIVER`; when the version is unknown both
/// are considered, SDL3's first.
fn sdl_keys(sdl_major: Option<u8>) -> &'static [&'static str] {
    match sdl_major {
        Some(2) => &["SDL_VIDEODRIVER"],
        Some(3) => &["SDL_VIDEO_DRIVER"],
        _ => &["SDL_VIDEO_DRIVER", "SDL_VIDEODRIVER"],
    }
}

/// Work out which backend the environment asked for, and which variable asked for it.
///
/// Checked in this order; the first match wins: `PROTON_ENABLE_WAYLAND=1`, the SDL variable the
/// process's SDL version reads (see [`sdl_keys`]), `GDK_BACKEND`, `QT_QPA_PLATFORM`.
pub fn requested_backend(
    vars: &[(String, String)],
    sdl_major: Option<u8>,
) -> Option<(Backend, String)> {
    if let Some(v) = env(vars, "PROTON_ENABLE_WAYLAND")
        && v == "1"
    {
        return Some((Backend::Wayland, "PROTON_ENABLE_WAYLAND=1".into()));
    }
    let keys = sdl_keys(sdl_major)
        .iter()
        .chain(&["GDK_BACKEND", "QT_QPA_PLATFORM"]);
    for &key in keys {
        if let Some(v) = env(vars, key)
            && let Some(b) = toolkit_backend(v)
        {
            return Some((b, format!("{key}={v}")));
        }
    }
    None
}

/// Warnings about environment variables the process ignores. Today: an SDL video-driver
/// variable for the other SDL major version (e.g. `SDL_VIDEODRIVER=wayland` on an SDL3 game whose
/// launcher script set `SDL_VIDEO_DRIVER=x11`, as Counter-Strike 2's does).
pub fn env_notes(vars: &[(String, String)], sdl_major: Option<u8>) -> Vec<String> {
    let (read, ignored) = match sdl_major {
        Some(3) => ("SDL_VIDEO_DRIVER", "SDL_VIDEODRIVER"),
        Some(2) => ("SDL_VIDEODRIVER", "SDL_VIDEO_DRIVER"),
        _ => return Vec::new(),
    };
    match (env(vars, ignored), env(vars, read)) {
        (Some(i), r) if r != Some(i) => vec![format!(
            "{ignored}={i} is ignored: this app uses SDL{}, which reads {read}",
            sdl_major.unwrap_or_default()
        )],
        _ => Vec::new(),
    }
}

/// A mismatch is a request for one backend that ended up on the other one.
pub fn is_mismatch(requested: Option<Backend>, actual: Backend) -> bool {
    matches!(
        (requested, actual),
        (Some(Backend::Wayland), Backend::X11) | (Some(Backend::X11), Backend::Wayland)
    )
}

/// Steam App ID from `SteamAppId`, falling back to `SteamGameId`. Zero and values that don't fit
/// a `u32` (non-Steam shortcuts use 64-bit game IDs) are ignored.
pub fn steam_app_id(vars: &[(String, String)]) -> Option<u32> {
    ["SteamAppId", "SteamGameId"]
        .iter()
        .filter_map(|k| env(vars, k))
        .filter_map(|v| v.parse::<u32>().ok())
        .find(|&id| id != 0)
}

/// Basename of a path that may use either `/` or `\` (Wine paths such as `Z:\games\Foo.exe`).
fn any_basename(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// For a Wine process, the `.exe` basename from its command line.
pub fn wine_exe_name(comm: &str, cmdline: &[String]) -> Option<String> {
    let exe_arg = cmdline
        .iter()
        .find(|a| a.to_ascii_lowercase().ends_with(".exe"))
        .map(|a| any_basename(a).to_string());
    let argv0_is_exe = cmdline
        .first()
        .is_some_and(|a| a.to_ascii_lowercase().contains(".exe"));
    if comm.to_ascii_lowercase().ends_with(".exe") || argv0_is_exe {
        exe_arg.or_else(|| Some(comm.to_string()))
    } else {
        None
    }
}

/// Wine/Proton support processes that run next to a game: Proton's `steam.exe` launcher shim,
/// the Wine desktop (`explorer.exe`), services and so on. They are never "the game".
pub fn is_wine_helper(name: &str) -> bool {
    const HELPERS: &[&str] = &[
        "steam.exe",
        "explorer.exe",
        "services.exe",
        "winedevice.exe",
        "plugplay.exe",
        "svchost.exe",
        "rpcss.exe",
        "tabtip.exe",
        "conhost.exe",
        "start.exe",
        "wineboot.exe",
        "winedbg.exe",
        "rundll32.exe",
        "cmd.exe",
        "iexplore.exe",
        "msiexec.exe",
        "crashpad_handler.exe",
        "steamwebhelper.exe",
        "steamerrorreporter.exe",
        "steamerrorreporter64.exe",
    ];
    HELPERS.iter().any(|h| h.eq_ignore_ascii_case(name))
}

/// `comm` is truncated to 15 bytes by the kernel.
const COMM_MAX: usize = 15;

/// Pick a display name: the Wine `.exe` name, else `comm`, unless `comm` was truncated and the
/// argv[0] or exe basename gives the full name. Returns `(name, is_wine)`.
pub fn display_name(comm: &str, cmdline: &[String], exe: Option<&str>) -> (String, bool) {
    if let Some(exe_name) = wine_exe_name(comm, cmdline) {
        return (exe_name, true);
    }
    if comm.len() >= COMM_MAX {
        let candidates = cmdline
            .first()
            .map(|a| any_basename(a))
            .into_iter()
            .chain(exe.map(any_basename));
        for c in candidates {
            if c.len() > comm.len() && c.starts_with(comm) {
                return (c.to_string(), false);
            }
        }
    }
    (comm.to_string(), false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn server_names() {
        use Backend::*;
        let cases = [
            ("/run/user/1000/wayland-0", Some(Wayland)),
            ("/run/user/1000/wayland-1", Some(Wayland)),
            ("/run/user/1000/wayland-proxy-10283", Some(Wayland)),
            ("@/tmp/.X11-unix/X0", Some(X11)),
            ("/tmp/.X11-unix/X1", Some(X11)),
            ("/run/user/1000/gamescope-0", Some(GamescopeNested)),
            ("/run/user/1000/bus", None),
            ("/run/user/1000/pipewire-0", None),
            ("/run/user/1000/kwin-xwayland-eis-socket.1510", None),
            ("/run/user/1000/wayland-0.lock", None),
            ("@/org/kde/something", None),
        ];
        for (name, want) in cases {
            assert_eq!(classify_server_name(name), want, "{name}");
        }
    }

    #[test]
    fn display_server_sockets() {
        assert!(is_display_server_socket("/run/user/1000/wayland-0"));
        assert!(is_display_server_socket("/run/user/1000/gamescope-12"));
        assert!(is_display_server_socket("@/tmp/.X11-unix/X0"));
        assert!(is_display_server_socket("/tmp/.X11-unix/X1"));
        assert!(!is_display_server_socket(
            "/run/user/1000/wayland-proxy-10283"
        ));
        assert!(!is_display_server_socket("/run/user/1000/wayland-"));
        assert!(!is_display_server_socket("/run/user/1000/pipewire-0"));
    }

    #[test]
    fn x_display_numbers() {
        assert_eq!(x_display_number("@/tmp/.X11-unix/X0"), Some(0));
        assert_eq!(x_display_number("/tmp/.X11-unix/X12"), Some(12));
        assert_eq!(x_display_number("/run/user/1000/wayland-0"), None);
        assert_eq!(x_display_number("/tmp/.X11-unix/Xfoo"), None);
    }

    #[test]
    fn short_names() {
        assert_eq!(short_name("@/tmp/.X11-unix/X0"), "X0");
        assert_eq!(short_name("/run/user/1000/wayland-1"), "wayland-1");
        assert_eq!(short_name("bus"), "bus");
    }

    #[test]
    fn gamescope_attribution() {
        assert!(is_gamescope_server(Some("Xwayland"), Some("gamescope")));
        assert!(is_gamescope_server(Some("Xwayland"), Some("gamescope-wl")));
        assert!(is_gamescope_server(Some("gamescope-wl"), None));
        assert!(!is_gamescope_server(Some("Xwayland"), Some("kwin_wayland")));
        assert!(!is_gamescope_server(None, None));
    }

    #[test]
    fn combining() {
        use Backend::*;
        assert_eq!(combine([]), None);
        assert_eq!(combine([Wayland, Wayland]), Some(Wayland));
        assert_eq!(combine([X11]), Some(X11));
        assert_eq!(combine([Wayland, X11]), Some(Mixed));
        assert_eq!(
            combine([GamescopeNested, GamescopeNested]),
            Some(GamescopeNested)
        );
        assert_eq!(combine([GamescopeNested, X11]), Some(Mixed));
    }

    #[test]
    fn requested() {
        use Backend::*;
        let r = |p: &[(&str, &str)]| requested_backend(&vars(p), None).map(|(b, _)| b);
        assert_eq!(r(&[]), None);
        assert_eq!(
            r(&[("WAYLAND_DISPLAY", "wayland-0"), ("DISPLAY", ":0")]),
            None
        );
        assert_eq!(r(&[("PROTON_ENABLE_WAYLAND", "1")]), Some(Wayland));
        assert_eq!(r(&[("PROTON_ENABLE_WAYLAND", "0")]), None);
        assert_eq!(r(&[("SDL_VIDEODRIVER", "wayland")]), Some(Wayland));
        assert_eq!(r(&[("SDL_VIDEODRIVER", "wayland,x11")]), Some(Wayland));
        assert_eq!(r(&[("SDL_VIDEODRIVER", "x11")]), Some(X11));
        assert_eq!(r(&[("SDL_VIDEODRIVER", "kmsdrm")]), None);
        assert_eq!(r(&[("GDK_BACKEND", "x11")]), Some(X11));
        assert_eq!(r(&[("GDK_BACKEND", "wayland,x11")]), Some(Wayland));
        assert_eq!(r(&[("QT_QPA_PLATFORM", "xcb")]), Some(X11));
        assert_eq!(r(&[("QT_QPA_PLATFORM", "wayland;xcb")]), Some(Wayland));
        // Proton wins over SDL.
        assert_eq!(
            r(&[("SDL_VIDEODRIVER", "x11"), ("PROTON_ENABLE_WAYLAND", "1")]),
            Some(Wayland)
        );
        let via = requested_backend(&vars(&[("PROTON_ENABLE_WAYLAND", "1")]), None)
            .unwrap()
            .1;
        assert_eq!(via, "PROTON_ENABLE_WAYLAND=1");
    }

    /// Counter-Strike 2: the user set the SDL2 name, cs2.sh set the SDL3 name.
    #[test]
    fn sdl3_reads_sdl_video_driver() {
        use Backend::*;
        let cs2 = vars(&[("SDL_VIDEODRIVER", "wayland"), ("SDL_VIDEO_DRIVER", "x11")]);
        assert_eq!(
            requested_backend(&cs2, Some(3)),
            Some((X11, "SDL_VIDEO_DRIVER=x11".into()))
        );
        assert_eq!(
            env_notes(&cs2, Some(3)),
            [
                "SDL_VIDEODRIVER=wayland is ignored: this app uses SDL3, which reads SDL_VIDEO_DRIVER"
            ]
        );
        // SDL2 reads only the old name.
        assert_eq!(
            requested_backend(&cs2, Some(2)),
            Some((Wayland, "SDL_VIDEODRIVER=wayland".into()))
        );
        // Unknown SDL version: SDL3's name first. No notes without a known version.
        assert_eq!(requested_backend(&cs2, None).map(|r| r.0), Some(X11));
        assert!(env_notes(&cs2, None).is_empty());
        // Both names agree: nothing to warn about.
        let both = vars(&[
            ("SDL_VIDEODRIVER", "wayland"),
            ("SDL_VIDEO_DRIVER", "wayland"),
        ]);
        assert!(env_notes(&both, Some(3)).is_empty());
        assert_eq!(
            requested_backend(&both, Some(3)).map(|r| r.0),
            Some(Wayland)
        );
    }

    #[test]
    fn mismatch() {
        use Backend::*;
        assert!(is_mismatch(Some(Wayland), X11));
        assert!(is_mismatch(Some(X11), Wayland));
        assert!(!is_mismatch(Some(Wayland), Wayland));
        assert!(!is_mismatch(Some(X11), X11));
        assert!(!is_mismatch(Some(Wayland), Mixed));
        assert!(!is_mismatch(Some(Wayland), GamescopeNested));
        assert!(!is_mismatch(None, X11));
    }

    #[test]
    fn steam_ids() {
        assert_eq!(
            steam_app_id(&vars(&[("SteamAppId", "1091500")])),
            Some(1091500)
        );
        assert_eq!(steam_app_id(&vars(&[("SteamGameId", "570")])), Some(570));
        assert_eq!(
            steam_app_id(&vars(&[("SteamAppId", "0"), ("SteamGameId", "570")])),
            Some(570)
        );
        // Non-Steam shortcut game IDs are 64-bit.
        assert_eq!(
            steam_app_id(&vars(&[("SteamGameId", "13432985391290589184")])),
            None
        );
        assert_eq!(steam_app_id(&vars(&[])), None);
    }

    #[test]
    fn wine_helpers() {
        assert!(is_wine_helper("steam.exe"));
        assert!(is_wine_helper("Explorer.EXE"));
        assert!(!is_wine_helper("Hades2.exe"));
        assert!(!is_wine_helper("steam"));
    }

    #[test]
    fn names() {
        assert_eq!(
            display_name(
                "Cyberpunk2077.e",
                &args(&["Z:\\games\\Cyberpunk 2077\\bin\\x64\\Cyberpunk2077.exe"]),
                Some("/usr/bin/wine64-preloader")
            ),
            ("Cyberpunk2077.exe".into(), true)
        );
        assert_eq!(
            display_name("Game.exe", &args(&["C:\\Game\\Game.exe", "-dx12"]), None),
            ("Game.exe".into(), true)
        );
        assert_eq!(
            display_name(
                "konsole",
                &args(&["/usr/bin/konsole"]),
                Some("/usr/bin/konsole")
            ),
            ("konsole".into(), false)
        );
        assert_eq!(
            display_name(
                "systemsettings_",
                &args(&["/usr/bin/systemsettings_long"]),
                None
            ),
            ("systemsettings_long".into(), false)
        );
        // Truncated comm that doesn't match argv[0]: keep comm.
        assert_eq!(
            display_name(
                "Isolated Web Co",
                &args(&["/usr/lib/firefox/firefox", "-contentproc"]),
                Some("/usr/lib/firefox/firefox")
            ),
            ("Isolated Web Co".into(), false)
        );
        // A non-Wine app with a .exe argument somewhere isn't Wine.
        assert_eq!(
            display_name("steam", &args(&["steam", "-applaunch", "foo.exe"]), None),
            ("steam".into(), false)
        );
    }
}
