#!/usr/bin/env bash
# Build which-way and install it for the current user (no root needed).
#
#   ./install.sh                  build, install to ~/.local/bin, start the tray at login and now
#   ./install.sh --notify         same, with Steam mismatch notifications enabled
#   ./install.sh --systemd        start at login with a systemd user unit instead of XDG autostart
#   ./install.sh --no-autostart   only install the binary
#   ./install.sh --no-start       don't start the tray right now
#   ./install.sh --bin-dir DIR    install somewhere other than ~/.local/bin
#
# Run it again to upgrade: it replaces the binary and restarts a running tray.
# Undo everything with ./uninstall.sh.
set -euo pipefail

cd "$(dirname "$(readlink -f "$0")")"

bin_dir="${HOME}/.local/bin"
autostart=xdg
start_now=1
tray_args=()

usage() { sed -n '2,13s/^# \{0,1\}//p' "$0"; }

while [[ $# -gt 0 ]]; do
  case "$1" in
    --notify) tray_args+=(--notify) ;;
    --games) tray_args+=(--games) ;;
    --interval)
      [[ $# -ge 2 ]] || { echo "--interval needs a value" >&2; exit 2; }
      tray_args+=(--interval "$2"); shift ;;
    --systemd) autostart=systemd ;;
    --no-autostart) autostart=none ;;
    --no-start) start_now=0 ;;
    --bin-dir)
      [[ $# -ge 2 ]] || { echo "--bin-dir needs a value" >&2; exit 2; }
      bin_dir="$2"; shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "Unknown option: $1" >&2; usage >&2; exit 2 ;;
  esac
  shift
done

say() { printf '==> %s\n' "$*"; }

config_home="${XDG_CONFIG_HOME:-$HOME/.config}"
unit_dir="$config_home/systemd/user"
unit_file="$unit_dir/which-way.service"
exe="$bin_dir/which-way"

# Stop running tray instances (only `which-way tray`, not CLI runs).
stop_tray() {
  if [[ -f "$unit_file" ]] && command -v systemctl >/dev/null; then
    systemctl --user stop which-way.service 2>/dev/null || true
  fi
  local pid
  for pid in $(pgrep -u "$(id -u)" -x which-way || true); do
    if tr '\0' ' ' <"/proc/$pid/cmdline" 2>/dev/null | grep -q ' tray'; then
      kill "$pid" 2>/dev/null || true
    fi
  done
}

command -v cargo >/dev/null || {
  echo "cargo not found. Install Rust first: https://rustup.rs (or: sudo pacman -S rustup)" >&2
  exit 1
}

say "Building (release)…"
cargo build --release --locked

say "Installing $exe"
stop_tray
install -Dm755 target/release/which-way "$exe"

case "$autostart" in
  xdg)
    # Switching from systemd to XDG autostart: remove the unit so the tray doesn't start twice.
    if [[ -f "$unit_file" ]]; then
      systemctl --user disable which-way.service 2>/dev/null || true
      rm -f "$unit_file"
      systemctl --user daemon-reload 2>/dev/null || true
    fi
    say "Enabling start at login (XDG autostart)"
    "$exe" tray "${tray_args[@]}" --install-autostart
    ;;
  systemd)
    command -v systemctl >/dev/null || { echo "systemctl not found; use the default XDG autostart" >&2; exit 1; }
    "$exe" tray --uninstall-autostart >/dev/null
    say "Installing systemd user unit $unit_file"
    exec_line="$exe tray"
    for a in "${tray_args[@]}"; do exec_line+=" $a"; done
    mkdir -p "$unit_dir"
    sed "s|^ExecStart=.*|ExecStart=$exec_line|" packaging/which-way.service >"$unit_file"
    systemctl --user daemon-reload
    systemctl --user enable which-way.service
    ;;
  none) ;;
esac

if [[ "$start_now" -eq 1 && "$autostart" != none ]]; then
  if [[ -z "${WAYLAND_DISPLAY:-}${DISPLAY:-}" ]]; then
    say "No graphical session detected; the tray will start at your next login."
  elif [[ "$autostart" == systemd ]]; then
    say "Starting the tray (systemd)"
    systemctl --user restart which-way.service
  else
    say "Starting the tray"
    setsid -f "$exe" tray "${tray_args[@]}" >/dev/null 2>&1 </dev/null
  fi
fi

case ":$PATH:" in
  *":$bin_dir:"*) ;;
  *) say "Note: $bin_dir is not on your PATH. Add it to run 'which-way' from a terminal." ;;
esac
if [[ "${XDG_CURRENT_DESKTOP:-}" == *GNOME* ]]; then
  say "GNOME: the tray icon needs the AppIndicator extension (gnome-shell-extension-appindicator)."
fi

say "Done. Try: which-way list"
