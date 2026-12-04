//! which-way: shows whether each graphical app talks to the compositor natively over Wayland or
//! through XWayland, and flags apps whose launch options asked for one but got the other.

mod autostart;
mod cli;
mod compositor;
mod model;
mod scan;
mod steam;
mod tray;
mod xwindows;

use std::time::Duration;

use anyhow::bail;
use clap::{Args, Parser, Subcommand};

use model::ScanFilter;
use scan::ScanOptions;

#[derive(Parser)]
#[command(version, about, long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// List display clients and how they are connected (the default command)
    List(ListArgs),
    /// Re-scan periodically and print clients that appear, exit or change
    Watch {
        #[command(flatten)]
        common: CommonArgs,
        /// Seconds between scans
        #[arg(long, default_value_t = 2.0)]
        interval: f64,
    },
    /// Run as a system tray icon
    Tray(TrayArgs),
}

#[derive(Args, Default)]
struct CommonArgs {
    /// Only show Steam games and Wine (.exe) processes
    #[arg(long)]
    games: bool,
    /// Also show display servers (compositor, Xwayland, gamescope) and inspection stats
    #[arg(long)]
    all: bool,
    /// Don't query the compositor IPC (Hyprland/Sway) for window titles
    #[arg(long)]
    no_ipc: bool,
}

impl CommonArgs {
    fn filter(&self) -> ScanFilter {
        ScanFilter {
            games_only: self.games,
            include_servers: self.all,
        }
    }

    fn scan_options(&self) -> ScanOptions {
        ScanOptions {
            use_ipc: !self.no_ipc,
        }
    }
}

#[derive(Args, Default)]
struct ListArgs {
    #[command(flatten)]
    common: CommonArgs,
    /// Print JSON instead of a table
    #[arg(long)]
    json: bool,
    /// Explain one process in detail: env vars and every resolved socket
    #[arg(long, value_name = "PID")]
    pid: Option<i32>,
    /// Print how long the scan took (to stderr)
    #[arg(long)]
    timing: bool,
}

#[derive(Args)]
struct TrayArgs {
    /// Seconds between scans
    #[arg(long, default_value_t = 3.0)]
    interval: f64,
    /// Send a desktop notification when a Steam game's backend doesn't match its launch options
    #[arg(long)]
    notify: bool,
    /// Only list Steam games and Wine processes (hides the "Other apps" submenu)
    #[arg(long)]
    games: bool,
    /// Don't query the compositor IPC (Hyprland/Sway) for window titles
    #[arg(long)]
    no_ipc: bool,
    /// Start the tray at login (writes ~/.config/autostart/which-way.desktop with the other
    /// options given here), then exit
    #[arg(long, conflicts_with = "uninstall_autostart")]
    install_autostart: bool,
    /// Remove the autostart entry, then exit
    #[arg(long)]
    uninstall_autostart: bool,
}

fn interval(secs: f64) -> anyhow::Result<Duration> {
    if !secs.is_finite() || secs < 0.2 {
        bail!("--interval must be at least 0.2 seconds");
    }
    Ok(Duration::from_secs_f64(secs))
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    match cli.command.unwrap_or(Command::List(ListArgs::default())) {
        Command::List(args) => {
            let result = scan::scan(args.common.scan_options())?;
            if let Some(pid) = args.pid {
                cli::print_detail(&result, pid, args.json)?;
            } else if args.json {
                cli::print_json(&result, args.common.filter())?;
            } else {
                cli::print_table(&result, args.common.filter(), args.timing);
            }
            if args.timing && (args.json || args.pid.is_some()) {
                eprintln!("scan: {:.1} ms", result.elapsed_ms);
            }
        }
        Command::Watch {
            common,
            interval: i,
        } => {
            cli::watch(common.filter(), interval(i)?, common.scan_options())?;
        }
        Command::Tray(args) => {
            if args.install_autostart {
                let mut tray_args = vec!["tray".to_string()];
                if args.interval != 3.0 {
                    tray_args.push("--interval".into());
                    tray_args.push(args.interval.to_string());
                }
                for (on, flag) in [
                    (args.notify, "--notify"),
                    (args.games, "--games"),
                    (args.no_ipc, "--no-ipc"),
                ] {
                    if on {
                        tray_args.push(flag.into());
                    }
                }
                let path = autostart::install(&tray_args)?;
                println!("Wrote {}", path.display());
                return Ok(());
            }
            if args.uninstall_autostart {
                match autostart::uninstall()? {
                    Some(path) => println!("Removed {}", path.display()),
                    None => println!("No autostart entry found."),
                }
                return Ok(());
            }
            tray::run(tray::TrayOptions {
                interval: interval(args.interval)?,
                notify: args.notify,
                games_only: args.games,
                scan: ScanOptions {
                    use_ipc: !args.no_ipc,
                },
            })?;
        }
    }
    Ok(())
}
