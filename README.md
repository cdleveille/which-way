# which-way

Shows, for every running graphical app or game, whether it talks to the compositor **natively
over Wayland** or through **XWayland (X11)**. It also flags apps whose launch options asked for
one backend but got the other.

The main use is checking Steam launch options such as `PROTON_ENABLE_WAYLAND=1` or
`SDL_VIDEO_DRIVER=wayland`: did they actually take effect?

It ships as one binary with a CLI (`which-way list`) and a system tray icon (`which-way tray`).
It runs as your normal user. It never needs root.

Tested on KDE Plasma 6 (Wayland). It should also work on Hyprland, Sway, other wlroots
compositors and GNOME. GNOME needs the
[AppIndicator extension](https://extensions.gnome.org/extension/615/appindicator-support/) to
show the tray icon.

## Install

The quickest way: build, install to `~/.local/bin`, start the tray now and at every login (no
root needed):

```sh
./install.sh                    # add --notify for mismatch notifications
./install.sh --systemd          # start at login with a systemd user unit instead of XDG autostart
./install.sh --no-autostart     # just install the binary
./install.sh --help             # all options
./uninstall.sh                  # undo all of it
```

Run `./install.sh` again to upgrade. It replaces the binary and restarts the tray.

Or install only the binary with cargo:

```sh
cargo install --path .          # installs ~/.cargo/bin/which-way
```

On Arch/CachyOS you can build a package from this checkout instead:

```sh
cd packaging && makepkg -si     # installs /usr/bin/which-way and a systemd user unit
```

## Usage

```sh
which-way                       # same as `which-way list`
which-way list --games          # only Steam games and Wine .exe processes
which-way list --all            # also display servers, plus how many processes were unreadable
which-way list --pid 12345      # explain one process: env vars and every socket
which-way list --json           # machine-readable output
which-way list --timing         # print how long the scan took
which-way watch --interval 2    # print clients as they appear, exit or change
which-way tray                  # tray icon
which-way tray --notify         # ...plus a notification when a Steam game gets the wrong backend
```

Example:

```
┌───────┬───────────────────┬────────────┬─────────────────────────┬───────────┬───────────┐
│ PID   ┆ Name              ┆ Actual     ┆ Requested               ┆ Steam App ┆ Servers   │
╞═══════╪═══════════════════╪════════════╪═════════════════════════╪═══════════╪═══════════╡
│ 41210 ┆ Cyberpunk2077.exe ┆ ⚠ XWayland ┆ PROTON_ENABLE_WAYLAND=1 ┆ 1091500   ┆ X0        │
│ 1529  ┆ plasmashell       ┆ Wayland    ┆ -                       ┆           ┆ wayland-0 │
│ 2132  ┆ steam             ┆ XWayland   ┆ -                       ┆           ┆ X0        │
└───────┴───────────────────┴────────────┴─────────────────────────┴───────────┴───────────┘
⚠ Cyberpunk2077.exe (41210): requested Wayland via PROTON_ENABLE_WAYLAND=1, but connected via XWayland
```

**Actual** can be:

| Value | Meaning |
|---|---|
| Wayland | Connected only to a Wayland compositor socket |
| XWayland | Connected only to an X server (XWayland on a Wayland desktop) |
| Mixed | Connected to both, and which-way couldn't tell which one shows its windows (see below) |
| Gamescope (nested) | Connected to a gamescope instance or its nested Xwayland |

### Tray

Left- or right-click the icon to open the menu:

- A header such as `12 Wayland · 6 XWayland · 3 Mixed` (one count per app, not per process)
- Steam games and Wine `.exe` processes, one short line each, such as `⚠ ○ XWayland   Hades II`.
  Mismatches come first, marked `⚠`. Hover over a game to see what was requested and by which
  variable, its Steam App ID, and one line per process (PID, backend, server sockets).
  Steam games are named from your local Steam library's app manifests, so the row shows
  "Hades II" rather than a process name like `steam.exe`.
- **Other apps (N)**: everything else, in a submenu you open by hovering.
- **Quit**

The menu needs no clicks to stay current. It re-scans when it opens and updates in place while
it's open. (Clicking any menu item closes the menu. The tray host does that, and apps can't
change it.) In the background it re-scans every 3 seconds (`--interval`) and only updates the
tray when something changed. `which-way tray --games` leaves out the **Other apps** submenu.

The icon is always `video-display`; it doesn't change or flash on a mismatch. Mismatches show up
in the menu (marked `⚠`) and in the tooltip when you hover over the icon. Use `--notify` if you
do want to be alerted.

### Steam launch options to check

| Game type | Launch options | Expected |
|---|---|---|
| Proton (Windows) game | *(none)* | XWayland |
| Proton (Windows) game | `PROTON_ENABLE_WAYLAND=1 %command%` | Wayland with GE-Proton. Valve's Proton builds (11.0, Experimental as of late 2026) ignore this variable and don't ship Wine's Wayland driver, so they show ⚠ mismatch |
| Native SDL game (e.g. Counter-Strike 2) | `SDL_VIDEO_DRIVER=wayland %command%` | Wayland |
| Native SDL game | `SDL_VIDEO_DRIVER=x11 %command%` | XWayland |
| Any game | `gamescope -- %command%` | Gamescope (nested) |

`SDL_VIDEO_DRIVER` is the SDL3 name. Older games built on SDL2 read `SDL_VIDEODRIVER` (no
second underscore) instead. If you're not sure which one a game uses, set both:
`SDL_VIDEO_DRIVER=wayland SDL_VIDEODRIVER=wayland %command%`. which-way shows an ⓘ note when a
game ignores the variable you set. For example, Counter-Strike 2's `cs2.sh` sets
`SDL_VIDEO_DRIVER=x11` unless you set it first, so the SDL2 name alone has no effect there.

## Start at login

**KDE Plasma, GNOME and most desktops** (XDG autostart):

```sh
which-way tray --install-autostart             # writes ~/.config/autostart/which-way.desktop
which-way tray --notify --install-autostart    # the other tray options are saved too
which-way tray --uninstall-autostart
```

**systemd user unit** (useful on Hyprland/Sway). The Arch package installs this unit. With
`cargo install`, save it as `~/.config/systemd/user/which-way.service` and change `ExecStart`
to `%h/.cargo/bin/which-way tray`:

```ini
[Unit]
Description=which-way tray icon (Wayland / XWayland inspector)
PartOf=graphical-session.target
After=graphical-session.target

[Service]
ExecStart=/usr/bin/which-way tray
Restart=on-failure
RestartSec=5

[Install]
WantedBy=graphical-session.target
```

```sh
systemctl --user enable --now which-way.service
```

Your compositor must export its environment to systemd for this to work (Plasma does this; on
Sway/Hyprland run `dbus-update-activation-environment --systemd --all` at startup).

## How detection works

Environment variables only show what was **requested**: almost every process has both `DISPLAY`
and `WAYLAND_DISPLAY` set. To see what is **actually** happening, which-way follows Unix socket
connections:

1. It walks `/proc/<pid>/fd/*` once to map socket inodes to PIDs.
2. It dumps every Unix socket with `NETLINK_SOCK_DIAG` (what `ss -xp` uses, no root needed).
   Each socket comes with its bound name and its peer's inode.
3. When a compositor accepts a connection, the server-side socket carries the listening path,
   such as `/run/user/1000/wayland-0` or `@/tmp/.X11-unix/X0`. Its peer inode is the client's
   socket, so the client process is the one holding that inode.
4. `wayland-*` names count as Wayland, `.X11-unix/X*` as X11, and `gamescope-*` (or an Xwayland
   started by gamescope) as Gamescope (nested).

The **Requested** column comes from `/proc/<pid>/environ`. The first match wins:
`PROTON_ENABLE_WAYLAND=1`, then the SDL variable the process actually reads (`SDL_VIDEO_DRIVER`
for SDL3, `SDL_VIDEODRIVER` for SDL2, worked out from which `libSDL` it loaded), then
`GDK_BACKEND`, `QT_QPA_PLATFORM` (`xcb` counts as X11). A mismatch means Wayland was requested and the app is on XWayland, or
the reverse.

For **Wine/Proton** processes that the sockets show as Mixed, which-way checks which display
driver Wine loaded (`winewayland.so` or `winex11.so` in `/proc/<pid>/maps`) and reports that.
Proton games often hold an extra X11 connection from the Steam overlay or other libraries even
when the game window is on Wayland. `list --pid` still shows both connections.

For any other process the sockets show as Mixed, which-way asks the X server (Xwayland) which
processes own visible X11 windows. It uses the X-Resource extension, which reports the real
host PID even for sandboxed apps, and falls back to `_NET_WM_PID`. A Mixed process that owns no
X11 window is reported as **Wayland**: its X11 connection is a side channel, such as the Steam
overlay loaded into a native game. If it does own an X11 window it stays Mixed. which-way only
asks when some app is Mixed, so Xwayland is already running, and it gives up after 1 second if
the X server doesn't answer.

On **Hyprland** and **Sway**, which-way also asks the compositor over its IPC socket for window
titles and whether each window is XWayland. Where that disagrees with the sockets (usually a
"Mixed" app), the compositor's answer wins for the window. `list --pid` still shows what the
sockets said. KWin and Mutter don't have a stable interface for this, so on Plasma and GNOME the
socket scan is used on its own. Use `--no-ipc` to turn the IPC lookup off.

A scan takes about 10 ms on a typical desktop (`which-way list --timing`). To check results by
hand, run `ss -xp | grep -E 'wayland|X11'`.

## Limitations

- **Startup environment only.** `/proc/<pid>/environ` is the environment the process started
  with. Chromium/Electron apps (VS Code, Discord, Steam's web helper) overwrite that memory to
  change their process title, so their env vars show as empty.
- **Unreadable processes.** Other users' processes, and processes that aren't dumpable (KWin, for
  example), can't be inspected. They are skipped. `list --all` shows how many of your processes
  were affected.
- **Connections without a socket path.** A compositor can hand a client a pre-connected socket
  (`WAYLAND_SOCKET`) instead of a path. Xwayland under KWin is one example. Those connections
  can't be attributed, so the process doesn't show up unless compositor IPC lists its window.
- **Mixed is only settled with evidence.** Many apps open both connections (toolkit probing,
  clipboard bridges, the Steam overlay). which-way reports Wayland or X11 only when Wine's
  display driver, X11 window ownership or Hyprland/Sway IPC says so. An app with windows on
  both, or with an X11 window whose owner can't be determined, stays Mixed. A process that
  hasn't mapped its X11 window yet can briefly show as Wayland.
- **Races.** Processes that start or exit mid-scan are skipped until the next scan.
- **The tray's own process** never appears in the list. It holds a D-Bus connection, not a display
  connection.

## Development

```sh
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
cargo test -- --ignored    # opens real test windows (xeyes, foot/konsole) and checks them
```

Code layout:

```
src/
  main.rs          CLI entry (clap): list, watch, tray
  model.rs         Backend, ClientInfo, ScanResult
  scan/mod.rs      scan(): joins sockets, processes and IPC
  scan/procs.rs    /proc walk, fd → inode map, environ/cmdline
  scan/sockdiag.rs NETLINK_SOCK_DIAG dump of AF_UNIX sockets
  scan/classify.rs pure rules: socket name → backend, requested backend, naming
  compositor.rs    Hyprland / Sway IPC
  tray.rs          StatusNotifierItem tray (ksni)
  cli.rs           table, JSON, detail and watch output
  autostart.rs     ~/.config/autostart entry
packaging/         Arch PKGBUILD and systemd user unit
```

## License

MIT. See [LICENSE](LICENSE).
