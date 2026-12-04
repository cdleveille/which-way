//! Terminal output: table, JSON, single-process detail, and watch mode.

use std::collections::HashMap;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use comfy_table::{ContentArrangement, Table, presets::UTF8_FULL_CONDENSED};

use crate::model::{Backend, ClientInfo, ScanFilter, ScanResult};
use crate::scan::{self, ScanOptions, classify::RELEVANT_ENV};

/// Sort for display: Steam games grouped by App ID first, then everything else by name.
fn display_order<'a>(clients: impl Iterator<Item = &'a ClientInfo>) -> Vec<&'a ClientInfo> {
    let mut v: Vec<_> = clients.collect();
    v.sort_by(|a, b| {
        (
            a.steam_app_id.is_none(),
            a.steam_app_id,
            a.title().to_lowercase(),
            a.pid,
        )
            .cmp(&(
                b.steam_app_id.is_none(),
                b.steam_app_id,
                b.title().to_lowercase(),
                b.pid,
            ))
    });
    v
}

/// `1145350 (Hades II)`, or just the ID when the name isn't in the local Steam library.
fn steam_cell(c: &ClientInfo) -> String {
    match (c.steam_app_id, &c.game_name) {
        (Some(id), Some(name)) => format!("{id} ({name})"),
        (Some(id), None) => id.to_string(),
        _ => String::new(),
    }
}

fn requested_cell(c: &ClientInfo) -> String {
    match (&c.requested, &c.requested_via) {
        (Some(_), Some(via)) => via.clone(),
        (Some(b), None) => b.to_string(),
        _ => "-".into(),
    }
}

pub fn print_table(result: &ScanResult, filter: ScanFilter, timing: bool) {
    let clients = display_order(result.filtered(filter));
    if clients.is_empty() {
        println!("No display clients found.");
    } else {
        let mut table = Table::new();
        table
            .load_style(UTF8_FULL_CONDENSED)
            .set_content_arrangement(ContentArrangement::Dynamic)
            .set_header(["PID", "Name", "Actual", "Requested", "Steam App", "Servers"]);
        for c in &clients {
            let actual = if c.mismatch {
                format!("⚠ {}", c.actual)
            } else {
                c.actual.to_string()
            };
            let mut name = c.title().to_string();
            if c.is_display_server {
                name.push_str(" (server)");
            }
            table.add_row([
                c.pid.to_string(),
                name,
                actual,
                requested_cell(c),
                steam_cell(c),
                c.servers.join(", "),
            ]);
        }
        println!("{table}");
    }

    for c in clients.iter().filter(|c| c.mismatch) {
        if let Some(reason) = c.mismatch_reason() {
            println!("⚠ {} ({}): {reason}", c.title(), c.pid);
        }
    }
    for c in &clients {
        for note in &c.notes {
            println!("ⓘ {} ({}): {note}", c.title(), c.pid);
        }
    }
    if filter.include_servers {
        for s in &result.display_servers {
            let owner = match (&s.comm, s.pid) {
                (Some(comm), Some(pid)) => format!("{comm} ({pid})"),
                _ => "owner not readable (usually the compositor)".into(),
            };
            println!("Display server socket {}: {owner}", s.socket);
        }
    }
    if filter.include_servers && result.uninspectable > 0 {
        println!(
            "{} of your processes not inspectable (fds unreadable).",
            result.uninspectable
        );
    }
    if let Some(ipc) = &result.compositor_ipc {
        println!("Window info from {ipc} IPC.");
    }
    if timing {
        eprintln!(
            "scan: {:.1} ms, {} processes",
            result.elapsed_ms, result.processes_scanned
        );
    }
}

pub fn print_json(result: &ScanResult, filter: ScanFilter) -> anyhow::Result<()> {
    let clients: Vec<&ClientInfo> = result.filtered(filter).collect();
    let out = serde_json::json!({
        "clients": clients,
        "display_servers": result.display_servers,
        "processes_scanned": result.processes_scanned,
        "uninspectable": result.uninspectable,
        "compositor_ipc": result.compositor_ipc,
        "elapsed_ms": result.elapsed_ms,
    });
    println!("{}", serde_json::to_string_pretty(&out)?);
    Ok(())
}

/// Explain one process in detail. Works for processes with no display connection too.
pub fn print_detail(result: &ScanResult, pid: i32, json: bool) -> anyhow::Result<()> {
    let Some(c) = result.clients.iter().find(|c| c.pid == pid) else {
        if !std::path::Path::new(&format!("/proc/{pid}")).exists() {
            bail!("no process with PID {pid}");
        }
        let details = scan::procs::details(pid);
        if json {
            println!("null");
            return Ok(());
        }
        println!("PID {pid} has no Wayland or X11 connection that this user can see.");
        println!("  cmdline: {}", details.cmdline.join(" "));
        print_env(&details.relevant_env);
        println!(
            "  (If it is another user's process, or its fds are unreadable, it can't be inspected.)"
        );
        return Ok(());
    };
    if json {
        println!("{}", serde_json::to_string_pretty(c)?);
        return Ok(());
    }

    println!("PID {}  {}", c.pid, c.name);
    println!("  parent PID: {}", c.ppid);
    println!("  cmdline:    {}", c.cmdline.join(" "));
    if c.steam_app_id.is_some() {
        println!("  Steam App:  {}", steam_cell(c));
    }
    if c.is_wine {
        match c.wine_driver {
            Some(Backend::Wayland) => println!("  Wine:       yes, display driver winewayland"),
            Some(Backend::X11) => println!("  Wine:       yes, display driver winex11"),
            _ => println!("  Wine:       yes, display driver unknown"),
        }
    }
    if c.is_display_server {
        println!("  Role:       display server (compositor / Xwayland / gamescope)");
    }
    println!("  Actual:     {}", c.actual);
    if c.socket_actual != Some(c.actual) {
        let s = c.socket_actual.map(|b| b.to_string());
        let decided_by = if !c.windows.is_empty() {
            "compositor IPC decides the window's backend"
        } else if c.wine_driver.is_some() {
            "Wine's display driver decides the window's backend"
        } else if c.owns_x11_window == Some(false) {
            "it owns no X11 window, so its windows are on Wayland"
        } else {
            "settled by other evidence"
        };
        println!(
            "  Sockets say: {} ({decided_by})",
            s.as_deref().unwrap_or("nothing visible")
        );
    }
    println!(
        "  Requested:  {}",
        match (&c.requested, &c.requested_via) {
            (Some(b), Some(via)) => format!("{b} (via {via})"),
            _ => "nothing specific".into(),
        }
    );
    if let Some(reason) = c.mismatch_reason() {
        println!("  ⚠ Mismatch: {reason}");
    }
    if let Some(v) = c.sdl_major {
        println!("  SDL:        {v}");
    }
    for note in &c.notes {
        println!("  ⓘ {note}");
    }
    print_env(&c.relevant_env);

    println!("  Connections:");
    if c.connections.is_empty() {
        println!("    (none visible)");
    }
    for conn in &c.connections {
        let server = match (&conn.server_comm, conn.server_pid) {
            (Some(comm), Some(p)) => format!("{comm} ({p})"),
            _ => "server process not readable".into(),
        };
        println!(
            "    {:<10} socket {} → {} [inode {}], {}",
            conn.kind.label(),
            conn.client_inode,
            conn.server_name,
            conn.server_inode,
            server
        );
    }
    if !c.windows.is_empty() {
        println!(
            "  Windows ({}):",
            result.compositor_ipc.as_deref().unwrap_or("IPC")
        );
        for w in &c.windows {
            println!("    {:<10} {}", w.backend.label(), w.title);
        }
    }
    Ok(())
}

fn print_env(env: &[(String, String)]) {
    println!("  Environment at startup (from /proc/<pid>/environ):");
    for key in RELEVANT_ENV {
        let value = env.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
        println!("    {key:<30} {}", value.unwrap_or("-"));
    }
}

/// Re-scan every `interval` and print new, exited and changed clients.
pub fn watch(filter: ScanFilter, interval: Duration, opts: ScanOptions) -> anyhow::Result<()> {
    let mut prev: HashMap<i32, ClientInfo> = HashMap::new();
    let mut first = true;
    let start = Instant::now();
    loop {
        let result = scan::scan(opts).context("scan failed")?;
        let now: HashMap<i32, ClientInfo> = result
            .filtered(filter)
            .map(|c| (c.pid, c.clone()))
            .collect();
        let stamp = clock(start);

        let mut lines = Vec::new();
        for c in display_order(now.values()) {
            match prev.get(&c.pid) {
                None => lines.push(format!("{stamp} + {}", describe(c))),
                Some(old) if old.actual != c.actual || old.mismatch != c.mismatch => {
                    lines.push(format!(
                        "{stamp} ~ {}  (was {})",
                        describe(c),
                        old.actual.label()
                    ));
                }
                _ => {}
            }
        }
        for old in display_order(prev.values().filter(|o| !now.contains_key(&o.pid))) {
            lines.push(format!("{stamp} - {:>7}  {}  exited", old.pid, old.title()));
        }
        if first && lines.is_empty() {
            println!("{stamp}   no display clients yet");
        }
        for l in lines {
            println!("{l}");
        }
        first = false;
        prev = now;
        thread::sleep(interval);
    }
}

fn describe(c: &ClientInfo) -> String {
    let mut s = format!("{:>7}  {:<18} {}", c.pid, c.actual.label(), c.title());
    if c.steam_app_id.is_some() {
        s.push_str(&format!("  (Steam {})", steam_cell(c)));
    }
    if let Some(r) = c.mismatch_reason() {
        s.push_str(&format!("  ⚠ {r}"));
    }
    s
}

/// Time since `watch` started, e.g. `[  12s]`.
fn clock(start: Instant) -> String {
    format!("[{:>5}s]", start.elapsed().as_secs())
}
