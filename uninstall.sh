#!/usr/bin/env bash
# Remove what install.sh set up: the running tray, start-at-login entries and the binary.
#
#   ./uninstall.sh                 remove ~/.local/bin/which-way
#   ./uninstall.sh --bin-dir DIR   remove DIR/which-way instead (if you installed there)
#
# A copy installed by the Arch package (/usr/bin/which-way) is left alone:
# remove that with `sudo pacman -R which-way`.
set -euo pipefail

bin_dir="${HOME}/.local/bin"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --bin-dir)
      [[ $# -ge 2 ]] || { echo "--bin-dir needs a value" >&2; exit 2; }
      bin_dir="$2"; shift ;;
    -h|--help) sed -n '2,9s/^# \{0,1\}//p' "$0"; exit 0 ;;
    *) echo "Unknown option: $1" >&2; exit 2 ;;
  esac
  shift
done

say() { printf '==> %s\n' "$*"; }

config_home="${XDG_CONFIG_HOME:-$HOME/.config}"
unit_file="$config_home/systemd/user/which-way.service"
desktop_file="$config_home/autostart/which-way.desktop"
exe="$bin_dir/which-way"

if [[ -f "$unit_file" ]]; then
  say "Removing systemd user unit $unit_file"
  systemctl --user disable --now which-way.service 2>/dev/null || true
  rm -f "$unit_file"
  systemctl --user daemon-reload 2>/dev/null || true
fi

if [[ -f "$desktop_file" ]]; then
  say "Removing autostart entry $desktop_file"
  rm -f "$desktop_file"
fi

# Stop running tray instances (only `which-way tray`, not CLI runs).
for pid in $(pgrep -u "$(id -u)" -x which-way || true); do
  if tr '\0' ' ' <"/proc/$pid/cmdline" 2>/dev/null | grep -q ' tray'; then
    say "Stopping tray (PID $pid)"
    kill "$pid" 2>/dev/null || true
  fi
done

if [[ -e "$exe" ]]; then
  say "Removing $exe"
  rm -f "$exe"
else
  say "No binary at $exe"
fi

if [[ -x /usr/bin/which-way ]] && pacman -Qo /usr/bin/which-way >/dev/null 2>&1; then
  say "The Arch package is still installed (/usr/bin/which-way). Remove it with: sudo pacman -R which-way"
fi

say "Done."
