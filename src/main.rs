#![cfg_attr(windows, windows_subsystem = "windows")]
//! NEST Program: Armored Core Recompilation Launcher.

mod api;
mod assets;
mod disc;
mod gui;
mod ini;
mod launcher;
mod platform;
mod releases;
mod selfupdate;
#[cfg(test)]
mod tests;

use launcher::NestLauncher;
use std::path::PathBuf;

struct CliArgs {
    data_dir: Option<PathBuf>,
    no_update_check: bool,
    title_screen: bool,
    fullscreen: bool,
    help: bool,
    version: bool,
}

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<CliArgs, String> {
    let mut out = CliArgs { data_dir: None, no_update_check: false, title_screen: false, fullscreen: false, help: false, version: false };
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => out.help = true,
            "-V" | "--version" => out.version = true,
            "--no-update-check" => out.no_update_check = true,
            "--title-screen" => out.title_screen = true,
            "--fullscreen" => out.fullscreen = true,
            // Flags from the old browser build, which passes them when it self-updates into this one.
            "--no-window" => {}
            "--port" => {
                it.next();
            }
            s if s.starts_with("--port=") => {}
            "--data-dir" => {
                let val = it.next().ok_or_else(|| "--data-dir requires a path".to_string())?;
                out.data_dir = Some(PathBuf::from(val));
            }
            s if s.starts_with("--data-dir=") => {
                out.data_dir = Some(PathBuf::from(&s["--data-dir=".len()..]));
            }
            other => return Err(format!("unrecognized argument: {other}")),
        }
    }
    Ok(out)
}

fn print_help() {
    println!(
        "NEST Program: Armored Core Recompilation Launcher v{}

USAGE:
    nest [OPTIONS]

OPTIONS:
    --data-dir <DIR>     Directory where NEST stores downloaded ports, saves, and settings
    --no-update-check    Skip checking GitHub releases on startup
    --title-screen       Open on the Title attract screen instead of Collection
    --fullscreen         Launch the app window in fullscreen mode
    -V, --version        Print version and exit
    -h, --help           Show this help message",
        launcher::NEST_VERSION
    );
}

fn run() -> Result<(), String> {
    let args = parse_args(std::env::args().skip(1))?;
    if args.help {
        print_help();
        return Ok(());
    }
    if args.version {
        println!("NEST {}", launcher::NEST_VERSION);
        return Ok(());
    }

    selfupdate::cleanup_old();

    let launcher = NestLauncher::new(args.data_dir).map_err(|e| format!("Failed to initialize NEST data directory: {e}"))?;
    if !args.no_update_check {
        launcher.maybe_auto_check_releases();
    }
    let fullscreen = args.fullscreen || launcher.start_fullscreen();
    let outcome = gui::run(launcher, gui::Options { title_screen: args.title_screen, fullscreen })?;
    if outcome.restart {
        selfupdate::relaunch();
    }
    Ok(())
}

fn main() {
    std::panic::set_hook(Box::new(|info| platform::show_error(&info.to_string())));
    if let Err(err) = run() {
        platform::show_error(&err.to_string());
        std::process::exit(1);
    }
}
