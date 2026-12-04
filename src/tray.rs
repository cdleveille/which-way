//! System tray (StatusNotifierItem) via `ksni`.
//!
//! Works on KDE Plasma natively, on waybar / other SNI hosts, and on GNOME with the
//! AppIndicator extension. Scanning runs on the main thread; ksni serves D-Bus on its own
//! thread, so a slow scan never blocks the menu.

use std::collections::{BTreeMap, HashSet};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::Duration;

use ksni::blocking::TrayMethods;
use ksni::menu::{StandardItem, SubMenu};
use ksni::{MenuItem, Status, ToolTip};

use crate::model::{Backend, ClientInfo, ScanFilter, ScanResult};
use crate::scan::{self, ScanOptions, classify};

pub struct TrayOptions {
    pub interval: Duration,
    pub notify: bool,
    pub games_only: bool,
    pub scan: ScanOptions,
}

enum Cmd {
    Refresh,
    Quit,
}

struct WhichWayTray {
    result: Option<ScanResult>,
    error: Option<String>,
    games_only: bool,
    tx: Sender<Cmd>,
}

/// A menu row: one process, a Steam game, or several processes of one app (same name).
struct Row<'a> {
    members: Vec<&'a ClientInfo>,
    steam_app_id: Option<u32>,
}

impl Row<'_> {
    fn backend(&self) -> Backend {
        classify::combine(self.members.iter().map(|c| c.actual)).unwrap_or(Backend::Mixed)
    }

    fn mismatch(&self) -> Option<&ClientInfo> {
        self.members.iter().copied().find(|c| c.mismatch)
    }

    fn is_game(&self) -> bool {
        self.members.iter().any(|c| c.is_game())
    }

    /// The member that best represents the group. Wine helpers such as Proton's `steam.exe`
    /// launcher never do while the game's own process is there.
    fn main(&self) -> &ClientInfo {
        let m = &self.members;
        let real: Vec<&ClientInfo> = m
            .iter()
            .copied()
            .filter(|c| !classify::is_wine_helper(&c.name))
            .collect();
        real.iter()
            .find(|c| c.mismatch)
            .or_else(|| real.iter().find(|c| c.is_wine))
            .or_else(|| real.iter().find(|c| !c.windows.is_empty()))
            .or_else(|| m.iter().find(|c| c.mismatch))
            .copied()
            .unwrap_or(m[0])
    }

    /// The Steam game name if known, else the main process's name.
    fn name(&self) -> &str {
        self.members
            .iter()
            .find_map(|c| c.game_name.as_deref())
            .unwrap_or_else(|| self.main().title())
    }

    /// Short top-level label; the details live in the row's submenu.
    fn label(&self) -> String {
        let backend = self.backend();
        let mut s = format!("{} {}   {}", backend.glyph(), backend.label(), self.name());
        if self.steam_app_id.is_none() && self.members.len() > 1 {
            s.push_str(&format!("  ({} processes)", self.members.len()));
        }
        if self.mismatch().is_some() {
            s = format!("⚠ {s}");
        }
        s
    }

    /// Games and multi-process apps open a submenu with details.
    fn has_details(&self) -> bool {
        self.members.len() > 1 || self.is_game() || self.mismatch().is_some()
    }

    /// Detail lines, each kept short so menus don't cut them off.
    fn details(&self) -> Vec<String> {
        let mut lines = Vec::new();
        let requester = self
            .mismatch()
            .or_else(|| self.members.iter().copied().find(|c| c.requested.is_some()));
        if let Some(c) = requester
            && let Some(req) = c.requested
        {
            let via = c.requested_via.as_deref().unwrap_or("environment");
            lines.push(format!("Requested:  {req}  ({via})"));
            let actual = format!("Actual:  {}", self.backend());
            lines.push(if self.mismatch().is_some() {
                format!("⚠ {actual}  (mismatch)")
            } else {
                actual
            });
        }
        let mut notes: Vec<&String> = self.members.iter().flat_map(|c| &c.notes).collect();
        notes.sort();
        notes.dedup();
        lines.extend(notes.into_iter().map(|n| format!("ⓘ {n}")));
        if let Some(id) = self.steam_app_id {
            lines.push(format!("Steam App {id}"));
        }
        lines
    }

    /// Members with the main process first and Wine helpers last.
    fn ordered_members(&self) -> Vec<&ClientInfo> {
        let main = self.main().pid;
        let mut v = self.members.clone();
        v.sort_by_key(|c| (c.pid != main, classify::is_wine_helper(&c.name), c.pid));
        v
    }
}

fn rows<'a>(clients: &[&'a ClientInfo]) -> Vec<Row<'a>> {
    #[derive(PartialEq, Eq, PartialOrd, Ord)]
    enum Key<'k> {
        Steam(u32),
        Name(&'k str),
    }
    let mut groups: BTreeMap<Key, Vec<&ClientInfo>> = BTreeMap::new();
    for &c in clients {
        let key = match c.steam_app_id {
            Some(id) => Key::Steam(id),
            None => Key::Name(c.title()),
        };
        groups.entry(key).or_default().push(c);
    }
    let mut rows: Vec<Row> = groups
        .into_iter()
        .map(|(key, members)| Row {
            members,
            steam_app_id: match key {
                Key::Steam(id) => Some(id),
                Key::Name(_) => None,
            },
        })
        .collect();
    // Mismatches first, then games, then everything else by name.
    rows.sort_by_key(|r| {
        (
            r.mismatch().is_none(),
            !r.is_game(),
            r.name().to_lowercase(),
        )
    });
    rows
}

/// dbusmenu treats `_` as a mnemonic marker; double it to show it literally.
fn menu_text(s: &str) -> String {
    s.replace('_', "__")
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn disabled_item(label: &str) -> MenuItem<WhichWayTray> {
    StandardItem {
        label: menu_text(label),
        enabled: false,
        ..Default::default()
    }
    .into()
}

/// One process inside a row's submenu: `○ XWayland   Hades2.exe   PID 1234 · X0`.
fn process_line(c: &ClientInfo) -> String {
    let mut line = format!(
        "{} {}   {}   PID {}",
        c.actual.glyph(),
        c.actual.label(),
        c.title(),
        c.pid
    );
    if !c.servers.is_empty() {
        line.push_str(&format!(" · {}", c.servers.join(", ")));
    }
    if c.mismatch {
        line = format!("⚠ {line}");
    }
    line
}

/// One menu entry for a row. Games and multi-process apps get a submenu with details and one
/// line per process.
fn row_item(row: &Row) -> MenuItem<WhichWayTray> {
    let label = menu_text(&row.label());
    if !row.has_details() {
        return StandardItem {
            label,
            ..Default::default()
        }
        .into();
    }
    let mut submenu: Vec<MenuItem<WhichWayTray>> = row
        .details()
        .iter()
        .map(|l| {
            StandardItem {
                label: menu_text(l),
                ..Default::default()
            }
            .into()
        })
        .collect();
    if !submenu.is_empty() {
        submenu.push(MenuItem::Separator);
    }
    submenu.extend(row.ordered_members().into_iter().map(|c| {
        StandardItem {
            label: menu_text(&process_line(c)),
            ..Default::default()
        }
        .into()
    }));
    SubMenu {
        label,
        submenu,
        ..Default::default()
    }
    .into()
}

impl WhichWayTray {
    fn visible(&self) -> Vec<&ClientInfo> {
        let filter = ScanFilter {
            games_only: self.games_only,
            include_servers: false,
        };
        self.result
            .as_ref()
            .map(|r| r.filtered(filter).collect())
            .unwrap_or_default()
    }

    /// Counts per backend, one per menu row (an app or Steam game, not a process).
    fn summary(clients: &[&ClientInfo]) -> String {
        let backends: Vec<Backend> = rows(clients).iter().map(Row::backend).collect();
        let count = |b| backends.iter().filter(|&&x| x == b).count();
        let mut parts = vec![
            format!("{} Wayland", count(Backend::Wayland)),
            format!("{} XWayland", count(Backend::X11)),
        ];
        for (b, label) in [
            (Backend::Mixed, "Mixed"),
            (Backend::GamescopeNested, "Gamescope"),
        ] {
            let n = count(b);
            if n > 0 {
                parts.push(format!("{n} {label}"));
            }
        }
        parts.join(" · ")
    }

    fn has_mismatch(&self) -> bool {
        self.result
            .as_ref()
            .is_some_and(|r| r.clients.iter().any(|c| c.mismatch && !c.is_display_server))
    }
}

impl ksni::Tray for WhichWayTray {
    const MENU_ON_ACTIVATE: bool = true;

    fn id(&self) -> String {
        env!("CARGO_PKG_NAME").into()
    }

    fn title(&self) -> String {
        "which-way".into()
    }

    fn icon_name(&self) -> String {
        if self.error.is_some() {
            "dialog-error".into()
        } else if self.has_mismatch() {
            "dialog-warning".into()
        } else {
            "video-display".into()
        }
    }

    fn attention_icon_name(&self) -> String {
        "dialog-warning".into()
    }

    fn status(&self) -> Status {
        if self.has_mismatch() {
            Status::NeedsAttention
        } else {
            Status::Active
        }
    }

    fn tool_tip(&self) -> ToolTip {
        let description = if let Some(e) = &self.error {
            html_escape(e)
        } else {
            let visible = self.visible();
            let mut lines = vec![Self::summary(&visible)];
            if let Some(r) = &self.result {
                let all: Vec<&ClientInfo> =
                    r.clients.iter().filter(|c| !c.is_display_server).collect();
                // One line per app, not per process.
                for row in rows(&all) {
                    if let Some(reason) = row.mismatch().and_then(|c| c.mismatch_reason()) {
                        lines.push(format!("⚠ {}: {reason}", row.name()));
                    }
                }
            }
            lines
                .iter()
                .map(|l| html_escape(l))
                .collect::<Vec<_>>()
                .join("<br/>")
        };
        ToolTip {
            icon_name: self.icon_name(),
            title: "which-way".into(),
            description,
            icon_pixmap: Vec::new(),
        }
    }

    /// Clicking an item closes the menu (the tray host does that, and the protocol has no way to
    /// keep it open), so the menu needs no clicks: it rescans whenever it opens and updates live
    /// while open, and non-game apps sit in a hover submenu instead of behind a toggle.
    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut items: Vec<MenuItem<Self>> = Vec::new();
        let visible = self.visible();

        let header = match (&self.error, &self.result) {
            (Some(e), _) => format!("Scan failed: {e}"),
            (None, None) => "Scanning…".into(),
            (None, Some(_)) => Self::summary(&visible),
        };
        items.push(disabled_item(&header));
        items.push(MenuItem::Separator);

        let (games, others): (Vec<Row>, Vec<Row>) = rows(&visible)
            .into_iter()
            .partition(|r| r.is_game() || r.mismatch().is_some());
        if self.result.is_some() {
            if games.is_empty() {
                items.push(disabled_item("No games running"));
            }
            items.extend(games.iter().map(row_item));
            if !others.is_empty() {
                items.push(MenuItem::Separator);
                items.push(
                    SubMenu {
                        label: format!("Other apps ({})", others.len()),
                        icon_name: "applications-other".into(),
                        submenu: others.iter().map(row_item).collect(),
                        ..Default::default()
                    }
                    .into(),
                );
            }
        }

        items.push(MenuItem::Separator);
        items.push(
            StandardItem {
                label: "Quit".into(),
                icon_name: "application-exit".into(),
                activate: Box::new(|t: &mut Self| {
                    let _ = t.tx.send(Cmd::Quit);
                }),
                ..Default::default()
            }
            .into(),
        );
        items
    }

    /// Rescan as soon as the menu opens. The scan runs on the scanner thread; when it finishes
    /// the open menu is updated in place.
    fn menu_about_to_show(&mut self) {
        let _ = self.tx.send(Cmd::Refresh);
    }

    fn watcher_offline(&self, _reason: ksni::OfflineReason) -> bool {
        eprintln!(
            "which-way: no system tray (StatusNotifierWatcher) is available right now. \
             On GNOME, install the AppIndicator extension. Waiting for one to appear…"
        );
        true
    }
}

/// Run the tray until "Quit" is chosen.
pub fn run(opts: TrayOptions) -> anyhow::Result<()> {
    let (tx, rx) = mpsc::channel();
    let tray = WhichWayTray {
        result: None,
        error: None,
        games_only: opts.games_only,
        tx,
    };
    let handle = tray
        .assume_sni_available(true)
        .spawn()
        .map_err(|e| anyhow::anyhow!("could not start the tray icon: {e}"))?;

    let mut notified: HashSet<u32> = HashSet::new();
    let mut last: Option<Result<Vec<ClientInfo>, String>> = None;
    loop {
        let scanned = scan::scan(opts.scan).map_err(|e| format!("{e:#}"));
        let comparable = scanned
            .as_ref()
            .map(|r| r.clients.clone())
            .map_err(Clone::clone);
        if last.as_ref() != Some(&comparable) {
            last = Some(comparable);
            if opts.notify
                && let Ok(r) = &scanned
            {
                notify_new_mismatches(r, &mut notified);
            }
            handle.update(move |t: &mut WhichWayTray| match scanned {
                Ok(r) => {
                    t.result = Some(r);
                    t.error = None;
                }
                Err(e) => t.error = Some(e),
            });
        }
        if handle.is_closed() {
            break;
        }
        match rx.recv_timeout(opts.interval) {
            Ok(Cmd::Refresh) | Err(RecvTimeoutError::Timeout) => {}
            Ok(Cmd::Quit) | Err(RecvTimeoutError::Disconnected) => break,
        }
        // Several refresh requests may have queued up (menu and submenus opening); one scan
        // answers them all.
        if rx.try_iter().any(|c| matches!(c, Cmd::Quit)) {
            break;
        }
    }
    handle.shutdown().wait();
    Ok(())
}

/// One notification per newly seen mismatched Steam game. A game that exits and is relaunched
/// is reported again.
fn notify_new_mismatches(result: &ScanResult, notified: &mut HashSet<u32>) {
    let running: HashSet<u32> = result
        .clients
        .iter()
        .filter_map(|c| c.steam_app_id)
        .collect();
    notified.retain(|id| running.contains(id));
    for c in result.clients.iter().filter(|c| c.mismatch) {
        let Some(id) = c.steam_app_id else { continue };
        if !notified.insert(id) {
            continue;
        }
        let body = c
            .mismatch_reason()
            .unwrap_or_else(|| "backend differs from what was requested".into());
        let res = notify_rust::Notification::new()
            .appname("which-way")
            .summary(&format!("{} (Steam {id}): {}", c.app_name(), c.actual))
            .body(&body)
            .icon("dialog-warning")
            .show();
        if let Err(e) = res {
            eprintln!("which-way: notification failed: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(pid: i32, name: &str, actual: Backend, app: Option<u32>) -> ClientInfo {
        ClientInfo {
            pid,
            ppid: 1,
            name: name.into(),
            cmdline: vec![],
            actual,
            socket_actual: Some(actual),
            servers: vec![],
            requested: None,
            requested_via: None,
            relevant_env: vec![],
            steam_app_id: app,
            game_name: None,
            wine_driver: None,
            owns_x11_window: None,
            sdl_major: None,
            notes: vec![],
            is_wine: name.ends_with(".exe"),
            is_display_server: false,
            mismatch: false,
            connections: vec![],
            windows: vec![],
        }
    }

    #[test]
    fn grouping_and_labels() {
        let mut bad = client(3, "Game.exe", Backend::X11, Some(42));
        bad.requested = Some(Backend::Wayland);
        bad.requested_via = Some("PROTON_ENABLE_WAYLAND=1".into());
        bad.mismatch = true;
        let clients = [
            client(1, "konsole", Backend::Wayland, None),
            client(2, "explorer.exe", Backend::X11, Some(42)),
            bad,
            client(4, "my_app", Backend::X11, None),
            client(5, "vesktop", Backend::Wayland, None),
            client(6, "vesktop", Backend::X11, None),
        ];
        let refs: Vec<&ClientInfo> = clients.iter().collect();
        let rows = rows(&refs);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].steam_app_id, Some(42));
        assert_eq!(rows[0].members.len(), 2);
        assert_eq!(rows[0].label(), "⚠ ○ XWayland   Game.exe");
        assert_eq!(
            rows[0].details(),
            [
                "Requested:  Wayland  (PROTON_ENABLE_WAYLAND=1)",
                "⚠ Actual:  XWayland  (mismatch)",
                "Steam App 42",
            ]
        );
        assert!(rows[0].has_details());
        assert!(!rows[1].has_details());
        assert_eq!(rows[1].label(), "● Wayland   konsole");
        assert_eq!(menu_text(&rows[2].label()), "○ XWayland   my__app");
        assert_eq!(rows[3].label(), "◐ Mixed   vesktop  (2 processes)");
        assert_eq!(
            WhichWayTray::summary(&refs),
            "1 Wayland · 2 XWayland · 1 Mixed"
        );
    }

    /// Proton: the `steam.exe` launcher shim must not stand in for the game, and the row is
    /// named after the Steam game.
    #[test]
    fn proton_game_uses_game_name_not_launcher() {
        let mut shim = client(10, "steam.exe", Backend::X11, Some(1145350));
        shim.requested = Some(Backend::Wayland);
        shim.requested_via = Some("PROTON_ENABLE_WAYLAND=1".into());
        shim.mismatch = true;
        shim.game_name = Some("Hades II".into());
        let mut game = shim.clone();
        game.pid = 11;
        game.name = "Hades2.exe".into();
        game.mismatch = true;
        let mut explorer = shim.clone();
        explorer.pid = 9;
        explorer.name = "explorer.exe".into();
        let clients = [explorer, shim, game];
        let refs: Vec<&ClientInfo> = clients.iter().collect();
        let rows = rows(&refs);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].main().name, "Hades2.exe");
        assert_eq!(rows[0].label(), "⚠ ○ XWayland   Hades II");
        let order: Vec<&str> = rows[0]
            .ordered_members()
            .iter()
            .map(|c| c.name.as_str())
            .collect();
        assert_eq!(order, ["Hades2.exe", "explorer.exe", "steam.exe"]);
        assert_eq!(
            process_line(rows[0].main()),
            "⚠ ○ XWayland   Hades2.exe   PID 11"
        );
    }
}
