#![cfg_attr(windows, windows_subsystem = "windows")]
//! NEST Program: Armored Core Recompilation Launcher.

mod assets;
mod disc;
mod ini;
mod launcher;
mod platform;
mod releases;
mod selfupdate;
mod server;
#[cfg(test)]
mod tests;

use launcher::NestLauncher;
use server::NestServer;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::thread;
use std::time::{Duration, Instant};

static SIGNAL_EXIT: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn handle_signal(_sig: libc::c_int) {
    SIGNAL_EXIT.store(true, Ordering::SeqCst);
}

#[cfg(unix)]
fn install_signal_handlers() {
    unsafe {
        libc::signal(libc::SIGTERM, handle_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGINT, handle_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGHUP, handle_signal as *const () as libc::sighandler_t);
    }
}

#[cfg(not(unix))]
fn install_signal_handlers() {}

struct CliArgs {
    data_dir: Option<PathBuf>,
    port: u16,
    no_window: bool,
    no_update_check: bool,
    title_screen: bool,
    fullscreen: bool,
    help: bool,
    version: bool,
}

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<CliArgs, String> {
    let mut out = CliArgs {
        data_dir: None,
        port: 0,
        no_window: false,
        no_update_check: false,
        title_screen: false,
        fullscreen: false,
        help: false,
        version: false,
    };

    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => out.help = true,
            "-V" | "--version" => out.version = true,
            "--no-window" => out.no_window = true,
            "--no-update-check" => out.no_update_check = true,
            "--title-screen" => out.title_screen = true,
            "--fullscreen" => out.fullscreen = true,
            "--data-dir" => {
                let val = it
                    .next()
                    .ok_or_else(|| "--data-dir requires a path".to_string())?;
                out.data_dir = Some(PathBuf::from(val));
            }
            s if s.starts_with("--data-dir=") => {
                out.data_dir = Some(PathBuf::from(&s["--data-dir=".len()..]));
            }
            "--port" => {
                let val = it
                    .next()
                    .ok_or_else(|| "--port requires a number".to_string())?;
                out.port = val
                    .parse::<u16>()
                    .map_err(|_| format!("invalid --port value: {val}"))?;
            }
            s if s.starts_with("--port=") => {
                let val = &s["--port=".len()..];
                out.port = val
                    .parse::<u16>()
                    .map_err(|_| format!("invalid --port value: {val}"))?;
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
    --port <PORT>        Localhost port to bind (0 for any free port)
    --no-window          Don't open a browser window
    --no-update-check    Skip checking GitHub releases on startup
    --title-screen       Open on the Title attract screen instead of Collection
    --fullscreen         Launch the app window in fullscreen mode
    -V, --version        Print version and exit
    -h, --help           Show this help message",
        launcher::NEST_VERSION
    );
}

fn terminate_browser(bproc: &mut Child, grace_ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(grace_ms);
    loop {
        if matches!(bproc.try_wait(), Ok(Some(_)) | Err(_)) {
            return;
        }
        if Instant::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_millis(25));
    }
    #[cfg(unix)]
    unsafe {
        libc::kill(bproc.id() as libc::pid_t, libc::SIGTERM);
    }
    #[cfg(not(unix))]
    {
        let _ = bproc.kill();
    }
    let term_deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if matches!(bproc.try_wait(), Ok(Some(_)) | Err(_)) {
            return;
        }
        if Instant::now() >= term_deadline {
            let _ = bproc.kill();
            let _ = bproc.wait();
            return;
        }
        thread::sleep(Duration::from_millis(40));
    }
}

enum BrowserLoopResult {
    Exited,
    Relaunch(bool),
}

fn wait_for_browser_exit(
    mut bproc: Child,
    exit: &AtomicBool,
    relaunch_fullscreen: &AtomicU8,
) -> BrowserLoopResult {
    loop {
        match bproc.try_wait() {
            Ok(Some(_)) => return BrowserLoopResult::Exited,
            Ok(None) => {}
            Err(_) => return BrowserLoopResult::Exited,
        }
        if SIGNAL_EXIT.load(Ordering::SeqCst) {
            let _ = bproc.kill();
            let _ = bproc.wait();
            return BrowserLoopResult::Exited;
        }
        if exit.load(Ordering::SeqCst) {
            terminate_browser(&mut bproc, 450);
            return BrowserLoopResult::Exited;
        }
        let req = relaunch_fullscreen.swap(0, Ordering::SeqCst);
        if req != 0 {
            terminate_browser(&mut bproc, 0);
            return BrowserLoopResult::Relaunch(req == 2);
        }
        thread::sleep(Duration::from_millis(80));
    }
}

fn spawn_browser(
    browser_path: &std::path::Path,
    url: &str,
    win_w: u32,
    win_h: u32,
    profile: &std::path::Path,
    fullscreen: bool,
) -> std::io::Result<Child> {
    let mut cmd = Command::new(browser_path);
    cmd.arg(format!("--app={url}"))
        .arg(format!("--window-size={win_w},{win_h}"))
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("--autoplay-policy=no-user-gesture-required")
        .arg(format!("--user-data-dir={}", profile.to_string_lossy()));
    #[cfg(unix)]
    {
        cmd.arg("--class=nest");
        // On Wayland, Chromium ignores --class for xdg_toplevel app_id and doesn't
        // expose _NET_WM_ICON, so the dock falls back to the Chromium icon. Running
        // under X11/XWayland when DISPLAY is set preserves WM_CLASS=nest (matching
        // StartupWMClass=nest in nest.desktop) and sets _NET_WM_ICON from our favicon.
        if std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty()) {
            cmd.arg("--ozone-platform=x11");
        }
    }
    if fullscreen {
        // Use --kiosk instead of --start-fullscreen / JS requestFullscreen() so Chromium
        // never shows the "To exit full screen, press and hold Esc" overlay bubble.
        cmd.arg("--kiosk");
    }
    cmd.spawn()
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

    install_signal_handlers();
    selfupdate::cleanup_old();

    let launcher = NestLauncher::new(args.data_dir)
        .map_err(|e| format!("Failed to initialize NEST data directory: {e}"))?;
    if !args.no_update_check {
        launcher.maybe_auto_check_releases();
    }

    let server = NestServer::bind(launcher.clone(), args.port)?;
    let suffix = if args.title_screen { "#title" } else { "" };
    let url = format!("http://127.0.0.1:{}/{suffix}", server.port);
    let _ = writeln!(std::io::stdout(), "NEST Launcher: {url}");
    let _ = std::io::stdout().flush();

    let server_thread = server.spawn();
    let browser = if args.no_window {
        None
    } else {
        platform::find_browser()
    };

    if let Some(browser_path) = browser {
        let (win_w, win_h) = platform::initial_window_size(None);
        let profile = launcher.work_dir.join("profile");
        let mut is_fullscreen = args.fullscreen || launcher.start_fullscreen();
        let mut current_url = url.clone();
        loop {
            match spawn_browser(&browser_path, &current_url, win_w, win_h, &profile, is_fullscreen) {
                Ok(bproc) => match wait_for_browser_exit(bproc, &server.exit, &server.relaunch_fullscreen) {
                    BrowserLoopResult::Exited => break,
                    BrowserLoopResult::Relaunch(fs_on) => {
                        is_fullscreen = fs_on;
                        current_url = format!("http://127.0.0.1:{}/?noboot=1#settings", server.port);
                    }
                },
                Err(e) => {
                    eprintln!("Could not launch browser {}: {e}", browser_path.display());
                    platform::open_url(&current_url);
                    while !server.exit.load(Ordering::SeqCst) && !SIGNAL_EXIT.load(Ordering::SeqCst) {
                        thread::sleep(Duration::from_millis(200));
                    }
                    break;
                }
            }
        }
    } else {
        if !args.no_window {
            platform::open_url(&url);
        }
        while !server.exit.load(Ordering::SeqCst) && !SIGNAL_EXIT.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(200));
        }
    }

    server.shutdown();
    let _ = server_thread.join();
    let restart = server.restart.load(Ordering::SeqCst);
    // Drop the listener first so a relaunch with the same --port can bind it.
    drop(server);
    if restart {
        selfupdate::relaunch();
    }
    Ok(())
}

fn main() {
    if let Err(err) = run() {
        eprintln!("NEST error: {err}");
        std::process::exit(1);
    }
}
