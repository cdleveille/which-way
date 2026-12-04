# Implementation Plan: `wlwho`, a Wayland/XWayland Inspector Tray App

> **Audience:** You are an LLM agent implementing this project from scratch in this repository.
> Read this whole document before writing code. Follow the phases in order. Each phase must
> build, pass `cargo clippy -- -D warnings` and `cargo fmt --check`, and be usable before you
> start the next one.

## 1. Goal

Build a Linux desktop utility in Rust that shows, for each running graphical app or game, whether it is
connected to the compositor **natively over Wayland** or through **XWayland (X11)**.

The main use case is checking Steam launch options:
- Proton/Windows games launched with `PROTON_ENABLE_WAYLAND=1`
- Native Linux SDL games launched with `SDL_VIDEODRIVER=wayland`

The user wants to confirm that these options actually took effect. The app should show both what
was **requested** (environment variables) and what is **actually happening** (live socket
connections), and point out any mismatch.

The tool ships in two forms from one binary:
1. A CLI (`wlwho list`), used for development, debugging and scripting.
2. A system tray daemon (`wlwho tray`). Clicking the tray icon shows the list.

**Target environment:** CachyOS (Arch-based), KDE Plasma 6 on Wayland is the main target.
Hyprland, Sway and GNOME (with the AppIndicator extension) should also work. The app runs as an
**unprivileged user**. Never require root.

## 2. Repository context

This repo is a minimal Rust template:
- `Cargo.toml`: single binary crate
- `src/main.rs`: entry point
- `rust-toolchain.toml`: pins stable and adds `rustfmt` and `clippy`
- `README.md`: template docs. Rewrite it for this project in the final phase.

Add dependencies with `cargo add`, not by hand-editing versions.

## 3. Core detection technique (read carefully)

### 3.1 Why the obvious approaches are not enough
- **Environment variables** (`WAYLAND_DISPLAY`, `DISPLAY`, `SDL_VIDEODRIVER`, …) only show what
  was *requested*. Most processes have both `DISPLAY` and `WAYLAND_DISPLAY` set. Use env vars only
  for the "requested" column.
- **`/proc/net/unix`** lists socket paths, but **client-side** sockets have no path. You can't
  tell from this file alone what a client socket is connected to.

### 3.2 The approach: follow Unix socket peers
Wayland and X11 clients talk to their servers over Unix domain sockets:
- Wayland: `$XDG_RUNTIME_DIR/wayland-N` (the compositor listens here)
- X11/XWayland: `/tmp/.X11-unix/XN`, plus the abstract socket `@/tmp/.X11-unix/XN`
  (Xwayland listens on both)

For each client process:
1. **Map socket inodes to PIDs.** Iterate `/proc/<pid>/fd/*`. `readlink` returns
   `socket:[<inode>]` for sockets. Build `HashMap<inode, Vec<pid>>`, since several processes can
   share an fd after `fork`. Ignore `EACCES`/`ENOENT` errors because processes come and go.
2. **Dump all Unix sockets with peer info and names** using `NETLINK_SOCK_DIAG`
   (`AF_UNIX`, `UDIAG_SHOW_NAME | UDIAG_SHOW_PEER`). This is what `ss -xp` uses internally and it
   **does not require root**. Each record gives `(inode, name?, peer_inode?)`.
3. On the server side, **accepted** sockets carry the listening socket's path as their name.
   So for a client socket `c` with peer inode `p`, `name(p)` is the server path, for example
   `/run/user/1000/wayland-0` or `@/tmp/.X11-unix/X0`.
4. Classify each process from the set of server names it is connected to:
   - name matches `wayland-\d+` (or any listening socket owned by a known compositor) → `Wayland`
   - name contains `.X11-unix/X` → `X11` (XWayland)
   - both → `Mixed`
   - neither → not a display client. Leave it out of the list by default.
5. **Optional server attribution:** use the inode→pid map from step 1 to find which process owns
   the peer socket. If the owner is `Xwayland` and its parent is `gamescope`, or the Wayland socket
   is `gamescope-N`, label the connection `Gamescope (nested)`. This matters a lot for Steam games
   run inside gamescope.

This works for processes inside pressure-vessel (Steam Linux Runtime) containers. The socket path
inside the container may differ, but the **server-side** name comes from the host compositor's
listening socket.

You can check results by hand with `ss -xp | grep -E 'wayland|X11'`.

### 3.3 Crates for this
- `procfs`: process listing, `fd()`, `environ()`, `cmdline()`, `stat()` (ppid and comm)
- `netlink-packet-sock-diag`, `netlink-packet-core`, `netlink-sys`: sock_diag dump
- **Fallback:** if implementing netlink becomes a blocker, temporarily parse `ss -xpn` output
  behind a `Backend` trait. The netlink path must be the default by the end of Phase 1.

### 3.4 "Requested" detection (from `/proc/<pid>/environ`)
Collect these if present: `PROTON_ENABLE_WAYLAND`, `SDL_VIDEODRIVER`, `WAYLAND_DISPLAY`,
`DISPLAY`, `GDK_BACKEND`, `QT_QPA_PLATFORM`, `ELECTRON_OZONE_PLATFORM_HINT`,
`MOZ_ENABLE_WAYLAND`, `SteamAppId`/`SteamGameId`.

Compute `requested: Option<Backend>`:
- `PROTON_ENABLE_WAYLAND=1` → Wayland
- `SDL_VIDEODRIVER` starting with `wayland` → Wayland; `x11` → X11
- `GDK_BACKEND`/`QT_QPA_PLATFORM` set to `wayland` or `x11` → that backend
- otherwise `None`

**Mismatch** means `requested == Wayland && actual == X11`, or the reverse. Flag it clearly.

Note: `environ` only shows the environment the process started with. Document this.

## 4. Grouping and naming

Raw per-PID output is noisy. A Proton game, for example, has `wineserver`, `pressure-vessel`,
reaper and the game `.exe`.

- **Display name:** for Wine processes (comm ends in `.exe`, or argv[0] contains `.exe`), use the
  `.exe` basename from `cmdline`. Otherwise use `comm`, or the `exe` basename if it's more
  readable.
- **Steam grouping:** processes that share a `SteamAppId`/`SteamGameId` form one group. Show the
  group with its App ID and expand to its display-client processes.
- **Exclusions (default on):** the compositor itself, `Xwayland`, and the tool's own process.
- **Filter mode:** `--games` / tray toggle "Games only" shows only processes with a Steam App ID
  or Wine `.exe`.

## 5. Data model (`src/model.rs`)

```rust
pub enum Backend { Wayland, X11, Mixed, GamescopeNested }

pub struct ClientInfo {
    pub pid: i32,
    pub ppid: i32,
    pub name: String,            // display name per §4
    pub cmdline: Vec<String>,
    pub actual: Backend,
    pub servers: Vec<String>,    // resolved server socket names, e.g. "wayland-0", "X0"
    pub requested: Option<Backend>,
    pub relevant_env: Vec<(String, String)>,
    pub steam_app_id: Option<u32>,
    pub mismatch: bool,
}
```

Derive `Debug, Clone, serde::Serialize`. Keep `Backend` `Copy + Eq`.

## 6. Module layout

```
src/
  main.rs          // clap entry: `list`, `tray`, `watch`
  model.rs
  scan/
    mod.rs         // pub fn scan() -> anyhow::Result<Vec<ClientInfo>>
    procs.rs       // /proc walking, fd->inode map, environ, naming
    sockdiag.rs    // netlink AF_UNIX dump -> Vec<UnixSock{inode,name,peer}>
    classify.rs    // pure functions: server name -> Backend, requested detection, mismatch
  tray.rs          // ksni tray implementation
  cli.rs           // table/JSON output
```

Keep `classify.rs` **pure** (no I/O) so it's easy to unit-test.

## 7. Phases

### Phase 1: Detection core and CLI
- Dependencies: `clap` (derive), `anyhow`, `procfs`, `netlink-*` (see §3.3), `serde`,
  `serde_json`, `comfy-table`, `regex` (or plain string matching).
- `wlwho list`: table with columns `PID | Name | Actual | Requested | Steam App | Servers`.
  Mark mismatched rows with `⚠` and a short reason.
- Flags: `--json`, `--games`, `--all` (include the compositor and Xwayland), `--pid <PID>`
  (explain one process in detail, including every env var from §3.4 and every resolved socket).
- `wlwho watch`: re-scan every N seconds (default 2) and print changes (new or exited clients).
- **Done when:** with `foot`/`konsole` (Wayland) and `xeyes` (X11) open, `wlwho list` labels both
  correctly, and the output matches `ss -xp`.

### Phase 2: Tray daemon
- Dependencies: `ksni` (StatusNotifierItem over D-Bus, pure Rust; supported natively by KDE,
  waybar and others), plus `tokio` if the `ksni` version in use is async.
- `wlwho tray`:
  - Re-scan on a timer (default 3 s, configurable with `--interval`). Push updates to the tray
    through the ksni handle **only when the result changed**.
  - **Menu (right-click, and left-click via `activate`):**
    - Header item (disabled): `N Wayland · M XWayland`
    - One item per client/group, e.g. `● Wayland   Cyberpunk2077.exe  (Steam 1091500)` or
      `○ XWayland  steam`. Steam groups become submenus listing their PIDs.
    - Mismatch items: prefix with `⚠` and append `requested Wayland via PROTON_ENABLE_WAYLAND`.
    - Separator, then a `Games only` checkmark toggle, `Refresh now`, `Quit`.
  - **Tooltip:** short summary, listing any mismatches.
  - **Icon:** use freedesktop themed icon names (no bundled assets needed yet). Normal state
    `video-display`; switch to `dialog-warning` while any mismatch exists.
  - **Notification (optional, behind `--notify`):** with `notify-rust`, send one desktop
    notification per newly seen mismatched Steam game.
- Scanning must not block the D-Bus thread. Run it on a background thread or task.
- **Done when:** launching a Steam game with and without `PROTON_ENABLE_WAYLAND=1` updates the
  tray within one interval and shows the correct backend.

### Phase 3: Compositor IPC enrichment (optional, best-effort)
Add a `compositor` module. If an IPC is available, use it to cross-check results and to show
**window titles** instead of process names:
- **Hyprland:** `hyprctl clients -j`, or the socket at
  `$XDG_RUNTIME_DIR/hypr/$HYPRLAND_INSTANCE_SIGNATURE/.socket.sock`. Each client has `pid`,
  `title` and `xwayland: bool`.
- **Sway:** `swaymsg -t get_tree` (or the i3-ipc socket). Nodes have `pid` and
  `shell: "xdg_shell" | "xwayland"`.
- **KDE/KWin:** investigate the KWin D-Bus/scripting interfaces for per-window PID and
  X11/Wayland status. **This is not verified.** Only implement it if you can confirm a stable
  interface. Otherwise skip it and rely on §3.
- If IPC data disagrees with socket data, prefer IPC for the **window**, but still show `Mixed`
  socket results in `--pid` detail output.

### Phase 4: Polish and packaging
- `--install-autostart` writes `~/.config/autostart/wlwho.desktop`. Also document a systemd user
  unit (`WantedBy=graphical-session.target`) in the README.
- Rewrite `README.md`: purpose, how detection works (short §3 summary), usage, Steam launch
  option examples, limitations (§9).
- Optional: an Arch `PKGBUILD` in `packaging/`.

## 8. Testing

- **Unit tests (`classify.rs`):** server name → `Backend`, including `wayland-0`, `wayland-1`,
  `@/tmp/.X11-unix/X0`, `/tmp/.X11-unix/X1`, `gamescope-0`, and unrelated sockets (`bus`,
  `pipewire-0`). Also test requested-backend detection and mismatch logic across env combinations.
- **Unit tests (`sockdiag.rs` and `procs.rs`):** factor parsing so it can be tested with
  fixtures. Don't mock the kernel.
- **Integration test (ignored by default, `#[ignore]`):** spawns `xeyes` and a Wayland client
  if they exist on `PATH`, runs `scan()`, and asserts the classifications.
- **Manual test matrix (record results in the PR description, not in the repo):**

| Case | Expected |
|---|---|
| `konsole` / `foot` | Wayland |
| `xeyes` | X11 |
| `GDK_BACKEND=x11 gnome-calculator` | X11, requested X11, no mismatch |
| Native SDL game, `SDL_VIDEODRIVER=wayland %command%` | Wayland |
| Native SDL game, `SDL_VIDEODRIVER=x11 %command%` | X11 |
| Proton game, default | X11 |
| Proton game, `PROTON_ENABLE_WAYLAND=1 %command%` | Wayland (if supported by Proton version), else ⚠ mismatch |
| Any game under `gamescope -- %command%` | Gamescope (nested) |

## 9. Known limitations and edge cases (handle gracefully, document)
- **Permissions:** `/proc/<pid>/fd` of other users' processes, and some sandboxed processes
  (Flatpak/bwrap user namespaces), may return `EACCES`. Skip them silently. Count them and show
  `N processes not inspectable` in `--all`/verbose output.
- **Races:** processes exit mid-scan. Treat all per-PID errors as "skip".
- **Mixed clients:** some apps open both connections (toolkit probing, clipboard bridges, Wine).
  Report `Mixed`, not a guess. Phase 3 IPC can say which one owns the window.
- **Multiple displays:** don't hardcode `wayland-0` or `X0`.
- **`environ` is a startup snapshot**, and it may be unreadable for some processes.
- **The tray app's own process:** exclude it, since it holds a D-Bus connection and not a display
  connection, but be explicit about it.

## 10. Code quality rules
- No `unsafe` unless netlink requires it. If so, isolate it in `sockdiag.rs` with a
  `// SAFETY:` comment.
- No root, no `setuid`, no shelling out in the default path (the `ss` fallback only applies under
  §3.3).
- `anyhow` at the binary boundary, typed errors inside `scan` where helpful.
- Keep scanning cheap: one `/proc` walk and one sock_diag dump per scan. Target under 50 ms on a
  typical desktop. Measure it with `wlwho list --timing` (a debug flag is fine).
- Every phase ends with `cargo fmt`, `cargo clippy -- -D warnings`, and `cargo test` passing.
