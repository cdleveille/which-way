//! XDG autostart entry (`~/.config/autostart/which-way.desktop`). Honored by KDE Plasma, GNOME
//! and most other desktops; tiling compositors usually need an `exec` line or a systemd user unit
//! instead (see the README).

use std::env;
use std::fs;
use std::path::PathBuf;

use anyhow::Context;

const FILE_NAME: &str = "which-way.desktop";

fn autostart_dir() -> anyhow::Result<PathBuf> {
    let config = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .context("neither XDG_CONFIG_HOME nor HOME is set")?;
    Ok(config.join("autostart"))
}

/// Quote one argument for a desktop entry `Exec=` line (Desktop Entry Spec, "Exec key").
fn quote_exec_arg(arg: &str) -> String {
    const RESERVED: &[char] = &[
        ' ', '\t', '\n', '"', '\'', '\\', '>', '<', '~', '|', '&', ';', '$', '*', '?', '#', '(',
        ')', '`', '=', '%',
    ];
    let arg = arg.replace('%', "%%");
    if !arg.contains(RESERVED) {
        return arg;
    }
    let mut out = String::from("\"");
    for ch in arg.chars() {
        if matches!(ch, '"' | '`' | '$' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('"');
    // Desktop entry string values also unescape backslashes once.
    out.replace('\\', "\\\\")
}

pub fn desktop_entry(exe: &str, args: &[String]) -> String {
    let exec = std::iter::once(exe)
        .chain(args.iter().map(String::as_str))
        .map(quote_exec_arg)
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=which-way\n\
         Comment=Shows which apps use Wayland or XWayland\n\
         Exec={exec}\n\
         Icon=video-display\n\
         Terminal=false\n\
         Categories=Utility;System;\n\
         X-GNOME-Autostart-enabled=true\n\
         X-KDE-autostart-phase=2\n"
    )
}

pub fn install(args: &[String]) -> anyhow::Result<PathBuf> {
    let exe = env::current_exe().context("can't find this program's path")?;
    let dir = autostart_dir()?;
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let path = dir.join(FILE_NAME);
    fs::write(&path, desktop_entry(&exe.to_string_lossy(), args))
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}

pub fn uninstall() -> anyhow::Result<Option<PathBuf>> {
    let path = autostart_dir()?.join(FILE_NAME);
    match fs::remove_file(&path) {
        Ok(()) => Ok(Some(path)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("removing {}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_quoting() {
        assert_eq!(quote_exec_arg("/usr/bin/which-way"), "/usr/bin/which-way");
        assert_eq!(
            quote_exec_arg("/home/me/My Apps/which-way"),
            "\"/home/me/My Apps/which-way\""
        );
        assert_eq!(quote_exec_arg("--interval=5"), "\"--interval=5\"");
        assert_eq!(quote_exec_arg("a$b"), "\"a\\\\$b\"");
    }

    #[test]
    fn entry() {
        let e = desktop_entry("/usr/bin/which-way", &["tray".into(), "--notify".into()]);
        assert!(e.contains("\nExec=/usr/bin/which-way tray --notify\n"));
    }
}
