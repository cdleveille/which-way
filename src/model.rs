//! Data types shared by the scanner, the CLI and the tray.

use std::fmt;

use serde::Serialize;

/// How a process is connected to the display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub enum Backend {
    /// Native Wayland connection to the host compositor.
    Wayland,
    /// X11 connection, which on a Wayland desktop means XWayland.
    X11,
    /// Connected to both a Wayland compositor and an X server.
    Mixed,
    /// Connected to a gamescope instance (its Wayland socket or its nested Xwayland).
    GamescopeNested,
}

impl Backend {
    /// Human-readable label used in the CLI and the tray.
    pub fn label(self) -> &'static str {
        match self {
            Backend::Wayland => "Wayland",
            Backend::X11 => "XWayland",
            Backend::Mixed => "Mixed",
            Backend::GamescopeNested => "Gamescope (nested)",
        }
    }

    /// Small glyph used in the tray menu.
    pub fn glyph(self) -> &'static str {
        match self {
            Backend::Wayland => "●",
            Backend::X11 => "○",
            Backend::Mixed => "◐",
            Backend::GamescopeNested => "◆",
        }
    }
}

impl fmt::Display for Backend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// One client-side socket connected to a display server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Connection {
    /// Inode of the client's own socket.
    pub client_inode: u64,
    /// Inode of the server-side (accepted) socket.
    pub server_inode: u64,
    /// Full name of the server socket, e.g. `/run/user/1000/wayland-0` or `@/tmp/.X11-unix/X0`.
    pub server_name: String,
    /// What this single connection counts as.
    pub kind: Backend,
    /// PID owning the server side, when it can be read.
    pub server_pid: Option<i32>,
    /// `comm` of the server process, when known.
    pub server_comm: Option<String>,
}

/// A window reported by the compositor's IPC (Hyprland, Sway).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Window {
    pub title: String,
    pub backend: Backend,
}

/// One process that holds at least one display connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClientInfo {
    pub pid: i32,
    pub ppid: i32,
    /// Display name (Wine `.exe` basename, or `comm`/exe name).
    pub name: String,
    pub cmdline: Vec<String>,
    /// Best answer for how this process talks to the display. Equals `socket_actual` unless
    /// Wine's display driver, X11 window ownership or the compositor IPC settled a Mixed socket
    /// result.
    pub actual: Backend,
    /// What the socket scan alone found.
    pub socket_actual: Option<Backend>,
    /// Short server socket names, e.g. `wayland-0`, `X0`.
    pub servers: Vec<String>,
    pub requested: Option<Backend>,
    /// The env assignment that produced `requested`, e.g. `PROTON_ENABLE_WAYLAND=1`.
    pub requested_via: Option<String>,
    pub relevant_env: Vec<(String, String)>,
    pub steam_app_id: Option<u32>,
    /// Game name from the local Steam library, e.g. "Hades II".
    pub game_name: Option<String>,
    pub is_wine: bool,
    /// For Wine processes: the display driver Wine loaded (`winewayland` → Wayland,
    /// `winex11` → X11), read from `/proc/<pid>/maps`. `None` if not Wine, unreadable, or both.
    pub wine_driver: Option<Backend>,
    /// Whether the process owns a visible X11 window. Only checked for Mixed socket results:
    /// `Some(false)` means its windows are on Wayland and the X11 connection is a side channel.
    pub owns_x11_window: Option<bool>,
    /// SDL major version the process loaded (2 or 3), when an SDL variable made it matter.
    pub sdl_major: Option<u8>,
    /// Warnings about the environment, e.g. a variable this app ignores.
    pub notes: Vec<String>,
    /// The process owns a display server socket (compositor, Xwayland, gamescope).
    pub is_display_server: bool,
    pub mismatch: bool,
    pub connections: Vec<Connection>,
    /// Windows the compositor IPC attributes to this PID.
    pub windows: Vec<Window>,
}

impl ClientInfo {
    /// Counts as a game for the "games only" filter.
    pub fn is_game(&self) -> bool {
        self.steam_app_id.is_some() || self.is_wine
    }

    /// Name to show to the user: the first window title if IPC gave one, else the process name.
    pub fn title(&self) -> &str {
        self.windows
            .iter()
            .map(|w| w.title.as_str())
            .find(|t| !t.is_empty())
            .unwrap_or(&self.name)
    }

    /// Name of the app this process belongs to: the Steam game name if known, else [`Self::title`].
    pub fn app_name(&self) -> &str {
        self.game_name.as_deref().unwrap_or_else(|| self.title())
    }

    /// One-line explanation of a mismatch, or `None` if there is none.
    pub fn mismatch_reason(&self) -> Option<String> {
        if !self.mismatch {
            return None;
        }
        let requested = self.requested?;
        let via = self.requested_via.as_deref().unwrap_or("environment");
        Some(format!(
            "requested {requested} via {via}, but connected via {}",
            self.actual
        ))
    }
}

/// A listening display socket and the process serving it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DisplayServer {
    /// Full socket name, e.g. `/run/user/1000/wayland-0` or `@/tmp/.X11-unix/X0`.
    pub socket: String,
    /// Owner, when its fds are readable (KWin's, for example, are not).
    pub pid: Option<i32>,
    pub comm: Option<String>,
}

/// Result of one scan.
#[derive(Debug, Clone, Serialize)]
pub struct ScanResult {
    /// All display clients, sorted by PID. Includes display servers; filter with [`ScanFilter`].
    pub clients: Vec<ClientInfo>,
    /// Listening Wayland/X11/gamescope sockets.
    pub display_servers: Vec<DisplayServer>,
    /// Processes owned by the current user that were walked.
    pub processes_scanned: usize,
    /// Processes owned by the current user whose fds could not be read.
    pub uninspectable: usize,
    /// Compositor whose IPC was used to enrich results, if any.
    pub compositor_ipc: Option<String>,
    /// Wall-clock time of the scan, in milliseconds.
    pub elapsed_ms: f64,
}

/// Which clients to show.
#[derive(Debug, Clone, Copy, Default)]
pub struct ScanFilter {
    /// Only Steam games and Wine processes.
    pub games_only: bool,
    /// Include display servers (compositor, Xwayland, gamescope).
    pub include_servers: bool,
}

impl ScanFilter {
    pub fn accepts(&self, c: &ClientInfo) -> bool {
        (self.include_servers || !c.is_display_server) && (!self.games_only || c.is_game())
    }
}

impl ScanResult {
    pub fn filtered(&self, filter: ScanFilter) -> impl Iterator<Item = &ClientInfo> {
        self.clients.iter().filter(move |c| filter.accepts(c))
    }
}
