//! Steam game names, read from the local library's app manifests (no network).
//!
//! Every Steam library has `steamapps/appmanifest_<appid>.acf` with the game's `"name"`, and
//! `steamapps/libraryfolders.vdf` in the Steam root lists every library folder.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// Steam root folders, relative to `$HOME`: native, the `~/.steam` symlinks, Flatpak and Snap.
const ROOTS: &[&str] = &[
    ".local/share/Steam",
    ".steam/steam",
    ".steam/root",
    ".var/app/com.valvesoftware.Steam/.local/share/Steam",
    ".var/app/com.valvesoftware.Steam/data/Steam",
    "snap/steam/common/.local/share/Steam",
];

/// The game's name for a Steam App ID, cached for the life of the process.
pub fn game_name(app_id: u32) -> Option<String> {
    static CACHE: OnceLock<Mutex<HashMap<u32, Option<String>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(hit) = cache.lock().ok()?.get(&app_id) {
        return hit.clone();
    }
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    let name = lookup(&home, app_id);
    cache.lock().ok()?.insert(app_id, name.clone());
    name
}

fn lookup(home: &Path, app_id: u32) -> Option<String> {
    let manifest = format!("appmanifest_{app_id}.acf");
    library_dirs(home).into_iter().find_map(|lib| {
        let text = fs::read_to_string(lib.join("steamapps").join(&manifest)).ok()?;
        vdf_values(&text, "name")
            .into_iter()
            .find(|n| !n.is_empty())
    })
}

/// All library folders: each Steam root plus the paths listed in its `libraryfolders.vdf`,
/// without duplicates (the `~/.steam` entries are usually symlinks to the native root).
fn library_dirs(home: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut push = |p: PathBuf| {
        let p = fs::canonicalize(&p).unwrap_or(p);
        if p.is_dir() && !dirs.contains(&p) {
            dirs.push(p);
        }
    };
    for root in ROOTS.iter().map(|r| home.join(r)) {
        for vdf in ["steamapps/libraryfolders.vdf", "config/libraryfolders.vdf"] {
            if let Ok(text) = fs::read_to_string(root.join(vdf)) {
                for path in vdf_values(&text, "path") {
                    push(PathBuf::from(path));
                }
            }
        }
        push(root);
    }
    dirs
}

/// Values of every `"key" "value"` pair with this key (case-insensitive) in Valve KeyValues text.
/// Nesting is ignored, which is enough for the two files read here.
pub fn vdf_values(text: &str, key: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let tokens = quoted_tokens(line);
            match tokens.as_slice() {
                [k, v] if k.eq_ignore_ascii_case(key) => Some(v.clone()),
                _ => None,
            }
        })
        .collect()
}

/// The double-quoted strings on one line, with `\"` and `\\` unescaped.
fn quoted_tokens(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c != '"' {
            continue;
        }
        let mut token = String::new();
        while let Some(c) = chars.next() {
            match c {
                '"' => break,
                '\\' => match chars.next() {
                    Some('n') => token.push('\n'),
                    Some('t') => token.push('\t'),
                    Some(other) => token.push(other),
                    None => {}
                },
                _ => token.push(c),
            }
        }
        tokens.push(token);
    }
    tokens
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str = "\"AppState\"\n{\n\t\"appid\"\t\t\"1145350\"\n\t\"Universe\"\t\t\"1\"\n\
        \t\"name\"\t\t\"Hades II\"\n\t\"installdir\"\t\t\"Hades II\"\n}\n";

    const LIBRARIES: &str = "\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\
        \t\t\"path\"\t\t\"/home/u/.local/share/Steam\"\n\t\t\"apps\"\n\t\t{\n\t\t\t\"228980\"\t\t\"1\"\n\t\t}\n\t}\n\
        \t\"1\"\n\t{\n\t\t\"path\"\t\t\"/run/media/u/NVME SSD/SteamLibrary\"\n\t}\n}\n";

    #[test]
    fn manifest_name() {
        assert_eq!(vdf_values(MANIFEST, "name"), ["Hades II"]);
    }

    #[test]
    fn library_paths() {
        assert_eq!(
            vdf_values(LIBRARIES, "path"),
            [
                "/home/u/.local/share/Steam",
                "/run/media/u/NVME SSD/SteamLibrary"
            ]
        );
    }

    #[test]
    fn escapes() {
        assert_eq!(
            quoted_tokens(r#"  "name"   "Say \"Hi\" \\ Bye"  "#),
            ["name", r#"Say "Hi" \ Bye"#]
        );
    }

    #[test]
    fn lookup_from_fixture_tree() {
        let dir = std::env::temp_dir().join(format!("which-way-steam-test-{}", std::process::id()));
        let root = dir.join(".local/share/Steam/steamapps");
        let other = dir.join("Games/SteamLibrary");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(other.join("steamapps")).unwrap();
        fs::write(
            root.join("libraryfolders.vdf"),
            format!(
                "\"libraryfolders\"\n{{\n\t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n}}\n",
                other.display()
            ),
        )
        .unwrap();
        fs::write(other.join("steamapps/appmanifest_1145350.acf"), MANIFEST).unwrap();

        assert_eq!(lookup(&dir, 1145350).as_deref(), Some("Hades II"));
        assert_eq!(lookup(&dir, 42), None);
        fs::remove_dir_all(&dir).unwrap();
    }
}
