//! OS integration helpers: paths, process checks, pickers, display sizing, detached spawn.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(target_os = "windows")]
pub const PLATFORM: &str = "windows";
#[cfg(target_os = "linux")]
pub const PLATFORM: &str = "linux";
#[cfg(target_os = "macos")]
pub const PLATFORM: &str = "darwin";
#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
pub const PLATFORM: &str = "other";

pub fn unix_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn unix_secs_u64() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn file_mtime_secs(path: &Path) -> u64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn file_mtime_ns(path: &Path) -> u128 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

pub fn home_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(p) = env::var_os("USERPROFILE") {
            return PathBuf::from(p);
        }
        PathBuf::from(".")
    }
    #[cfg(not(windows))]
    {
        env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
    }
}

pub fn expand_and_abs(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    let expanded = if let Some(rest) = trimmed.strip_prefix("~/") {
        home_dir().join(rest)
    } else if trimmed == "~" {
        home_dir()
    } else {
        PathBuf::from(trimmed)
    };
    if expanded.is_absolute() {
        expanded
    } else {
        env::current_dir().unwrap_or_else(|_| PathBuf::from(".")).join(expanded)
    }
}

pub fn default_data_dir() -> PathBuf {
    if let Ok(env_val) = env::var("NEST_DATA_DIR") {
        let t = env_val.trim();
        if !t.is_empty() {
            return expand_and_abs(t);
        }
    }
    if PLATFORM == "windows" {
        let base = env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(home_dir);
        return base.join("NEST");
    }
    if PLATFORM == "darwin" {
        return home_dir().join("Library/Application Support/NEST");
    }
    let xdg = env::var_os("XDG_DATA_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".local/share"));
    xdg.join("nest-launcher")
}

pub fn which(name: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let cand = dir.join(name);
        if is_executable_file(&cand) {
            return Some(cand);
        }
        #[cfg(windows)]
        {
            if Path::new(name).extension().is_none() {
                for ext in ["exe", "cmd", "bat"] {
                    let c = dir.join(format!("{name}.{ext}"));
                    if c.is_file() {
                        return Some(c);
                    }
                }
            }
        }
    }
    None
}

pub fn is_executable_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path)
            .map(|m| (m.permissions().mode() & 0o111) != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

pub fn set_executable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = fs::metadata(path) {
            let mut perms = meta.permissions();
            perms.set_mode(perms.mode() | 0o755);
            let _ = fs::set_permissions(path, perms);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

pub fn process_exe(pid: u32) -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        let link = fs::read_link(format!("/proc/{pid}/exe")).ok()?;
        let s = link.to_string_lossy();
        let cleaned = s.strip_suffix(" (deleted)").unwrap_or(&s);
        Some(PathBuf::from(cleaned))
    }
    #[cfg(windows)]
    {
        let _ = pid;
        None
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = pid;
        None
    }
}

pub fn same_file(a: Option<&Path>, b: Option<&Path>) -> bool {
    match (a, b) {
        (Some(pa), Some(pb)) => {
            let ca = fs::canonicalize(pa).unwrap_or_else(|_| pa.to_path_buf());
            let cb = fs::canonicalize(pb).unwrap_or_else(|_| pb.to_path_buf());
            #[cfg(windows)]
            {
                ca.to_string_lossy().to_ascii_lowercase() == cb.to_string_lossy().to_ascii_lowercase()
            }
            #[cfg(not(windows))]
            {
                ca == cb
            }
        }
        _ => false,
    }
}

pub fn read_pid(path: &Path) -> Option<u32> {
    fs::read_to_string(path).ok()?.trim().parse::<u32>().ok()
}

pub fn write_pid(path: &Path, pid: Option<u32>) {
    match pid {
        None => {
            let _ = fs::remove_file(path);
        }
        Some(p) => {
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::write(path, p.to_string());
        }
    }
}

pub fn open_with_os(path: &str) {
    #[cfg(windows)]
    {
        let _ = Command::new("cmd")
            .args(["/C", "start", "", path])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open")
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        use std::os::unix::process::CommandExt;
        let _ = Command::new("xdg-open")
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn();
    }
}

pub fn open_url(url: &str) {
    open_with_os(url);
}

pub fn spawn_detached(exe: &Path, args: &[String], cwd: &Path) -> std::io::Result<Child> {
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    // Scrub AppImage mount env vars so launched games do not inherit the AppImage environment.
    for key in ["APPDIR", "APPIMAGE", "ARGV0", "OWD"] {
        cmd.env_remove(key);
    }
    cmd.env("PS2HOST_NO_LAUNCHER", "1");
    cmd.env("RECOMPLAUNCHER", "1");

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }

    cmd.spawn()
}

pub fn pick_file(title: &str, kind: &str) -> Option<String> {
    let (win_filter, zen_filter, kd_filter) = match kind {
        "cover" => (
            "Images (*.png;*.jpg;*.jpeg;*.webp)|*.png;*.jpg;*.jpeg;*.webp|All files (*.*)|*.*",
            "Images | *.png *.PNG *.jpg *.JPG *.jpeg *.JPEG *.webp *.WEBP",
            "*.png *.jpg *.jpeg *.webp|Images",
        ),
        "exe" => (
            "Executables (*.exe)|*.exe|All files (*.*)|*.*",
            "Executables | * *.AppImage",
            "*|Executables",
        ),
        _ => (
            "Disc images (*.iso;*.chd;*.bin;*.cue)|*.iso;*.chd;*.bin;*.cue|All files (*.*)|*.*",
            "Disc images | *.iso *.ISO *.chd *.CHD *.bin *.BIN *.cue *.CUE",
            "*.iso *.chd *.bin *.cue|Disc images",
        ),
    };

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let esc = title.replace('\'', "''");
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms;\
             $o = New-Object System.Windows.Forms.Form -Property @{{TopMost=$true}};\
             $d = New-Object System.Windows.Forms.OpenFileDialog;\
             $d.Title = '{esc}';\
             $d.Filter = '{win_filter}';\
             if ($d.ShowDialog($o) -eq 'OK') {{ [Console]::OutputEncoding = [Text.Encoding]::UTF8; [Console]::Out.Write($d.FileName) }}"
        );
        let out = Command::new("powershell")
            .args(["-NoProfile", "-STA", "-Command", &script])
            .creation_flags(0x0800_0000)
            .stdin(Stdio::null())
            .output()
            .ok()?;
        let s = String::from_utf8_lossy(&out.stdout).trim_matches(['\r', '\n']).to_string();
        return if out.status.success() && !s.is_empty() { Some(s) } else { None };
    }
    #[cfg(target_os = "macos")]
    {
        let _ = (win_filter, zen_filter, kd_filter);
        let out = Command::new("osascript")
            .args(["-e", &format!("POSIX path of (choose file with prompt \"{title}\")")])
            .stdin(Stdio::null())
            .output()
            .ok()?;
        let s = String::from_utf8_lossy(&out.stdout).trim_matches(['\r', '\n']).to_string();
        return if out.status.success() && !s.is_empty() { Some(s) } else { None };
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = win_filter;
        if let Some(zen) = which("zenity") {
            let out = Command::new(zen)
                .args([
                    "--file-selection",
                    &format!("--title={title}"),
                    &format!("--file-filter={zen_filter}"),
                ])
                .stdin(Stdio::null())
                .output()
                .ok()?;
            let s = String::from_utf8_lossy(&out.stdout).trim_matches(['\r', '\n']).to_string();
            return if out.status.success() && !s.is_empty() { Some(s) } else { None };
        }
        if let Some(kd) = which("kdialog") {
            let home = home_dir().to_string_lossy().to_string();
            let out = Command::new(kd)
                .args(["--getopenfilename", &home, kd_filter, "--title", title])
                .stdin(Stdio::null())
                .output()
                .ok()?;
            let s = String::from_utf8_lossy(&out.stdout).trim_matches(['\r', '\n']).to_string();
            return if out.status.success() && !s.is_empty() { Some(s) } else { None };
        }
        None
    }
}

pub fn pick_folder(title: &str) -> Option<String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let esc = title.replace('\'', "''");
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms;\
             $o = New-Object System.Windows.Forms.Form -Property @{{TopMost=$true}};\
             $d = New-Object System.Windows.Forms.FolderBrowserDialog;\
             $d.Description = '{esc}';\
             if ($d.ShowDialog($o) -eq 'OK') {{ [Console]::OutputEncoding = [Text.Encoding]::UTF8; [Console]::Out.Write($d.SelectedPath) }}"
        );
        let out = Command::new("powershell")
            .args(["-NoProfile", "-STA", "-Command", &script])
            .creation_flags(0x0800_0000)
            .stdin(Stdio::null())
            .output()
            .ok()?;
        let s = String::from_utf8_lossy(&out.stdout).trim_matches(['\r', '\n']).to_string();
        return if out.status.success() && !s.is_empty() { Some(s) } else { None };
    }
    #[cfg(target_os = "macos")]
    {
        let out = Command::new("osascript")
            .args(["-e", &format!("POSIX path of (choose folder with prompt \"{title}\")")])
            .stdin(Stdio::null())
            .output()
            .ok()?;
        let s = String::from_utf8_lossy(&out.stdout).trim_matches(['\r', '\n']).to_string();
        return if out.status.success() && !s.is_empty() { Some(s) } else { None };
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(zen) = which("zenity") {
            let out = Command::new(zen)
                .args(["--file-selection", "--directory", &format!("--title={title}")])
                .stdin(Stdio::null())
                .output()
                .ok()?;
            let s = String::from_utf8_lossy(&out.stdout).trim_matches(['\r', '\n']).to_string();
            return if out.status.success() && !s.is_empty() { Some(s) } else { None };
        }
        if let Some(kd) = which("kdialog") {
            let home = home_dir().to_string_lossy().to_string();
            let out = Command::new(kd)
                .args(["--getexistingdirectory", &home, "--title", title])
                .stdin(Stdio::null())
                .output()
                .ok()?;
            let s = String::from_utf8_lossy(&out.stdout).trim_matches(['\r', '\n']).to_string();
            return if out.status.success() && !s.is_empty() { Some(s) } else { None };
        }
        None
    }
}

pub fn find_browser() -> Option<PathBuf> {
    for name in [
        "chromium",
        "chromium-browser",
        "google-chrome",
        "google-chrome-stable",
        "brave",
        "brave-browser",
        "microsoft-edge",
        "microsoft-edge-stable",
        "msedge",
    ] {
        if let Some(p) = which(name) {
            return Some(p);
        }
    }
    #[cfg(windows)]
    {
        for var in ["ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"] {
            if let Some(root) = env::var_os(var) {
                let root = PathBuf::from(root);
                for rel in [
                    r"Microsoft\Edge\Application\msedge.exe",
                    r"Google\Chrome\Application\chrome.exe",
                    r"BraveSoftware\Brave-Browser\Application\brave.exe",
                ] {
                    let cand = root.join(rel);
                    if cand.is_file() {
                        return Some(cand);
                    }
                }
            }
        }
    }
    None
}

fn parse_wxh_after(s: &str) -> Option<(u32, u32)> {
    // Parse leading "<W>x<H>+" token
    let plus = s.find('+')?;
    let pair = &s[..plus];
    let (ws, hs) = pair.split_once('x')?;
    let w = ws.parse::<u32>().ok()?;
    let h = hs.parse::<u32>().ok()?;
    if w >= 800 && h >= 600 {
        Some((w, h))
    } else {
        None
    }
}

pub fn detect_primary_display() -> Option<(u32, u32)> {
    #[cfg(target_os = "linux")]
    {
        let xr = which("xrandr")?;
        let out = Command::new(xr)
            .arg("--current")
            .stderr(Stdio::null())
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let mut fallback = None;
        for line in text.lines() {
            if !line.contains(" connected ") {
                continue;
            }
            let tokens: Vec<&str> = line.split_whitespace().collect();
            let is_primary = tokens.contains(&"primary");
            for tok in tokens {
                if let Some(dims) = parse_wxh_after(tok) {
                    if is_primary {
                        return Some(dims);
                    }
                    if fallback.is_none() {
                        fallback = Some(dims);
                    }
                    break;
                }
            }
        }
        fallback
    }
    #[cfg(windows)]
    {
        #[link(name = "user32")]
        extern "system" {
            fn GetSystemMetrics(index: i32) -> i32;
        }
        let (w, h) = unsafe { (GetSystemMetrics(0), GetSystemMetrics(1)) };
        if w >= 800 && h >= 600 {
            Some((w as u32, h as u32))
        } else {
            None
        }
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        None
    }
}

pub fn initial_window_size(screen_size: Option<(u32, u32)>) -> (u32, u32) {
    let dims = screen_size.or_else(detect_primary_display);
    let (mw, mh) = match dims {
        Some((w, h)) if w >= 800 && h >= 600 => (w, h),
        _ => return (1600, 900),
    };
    let ar = mw as f64 / mh as f64;
    if (1.74..=1.82).contains(&ar) && mw >= 1760 && mh >= 1000 {
        return (1600, 900);
    }
    if (1.56..=1.64).contains(&ar) && mw >= 1760 && mh >= 1100 {
        return (1600, 1000);
    }
    if mw <= 1440 || mh <= 840 {
        return (mw, mh);
    }
    let mut h = (mh as f64 * 0.82).round().clamp(720.0, 900.0) as u32;
    let mut w = (h as f64 * ar).round() as u32;
    let max_w = (mw as f64 * 0.88).round() as u32;
    if w > max_w {
        w = max_w;
        h = ((w as f64 / ar).round() as u32).max(600);
    }
    (w, h)
}

pub fn generate_token() -> String {
    let mut buf = [0u8; 24];
    getrandom::getrandom(&mut buf).expect("CSPRNG failure");
    // URL-safe base64 without padding (matches Python secrets.token_urlsafe(24))
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(32);
    for chunk in buf.chunks_exact(3) {
        let n = ((chunk[0] as u32) << 16) | ((chunk[1] as u32) << 8) | (chunk[2] as u32);
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(TABLE[((n >> 6) & 63) as usize] as char);
        out.push(TABLE[(n & 63) as usize] as char);
    }
    out
}

pub fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(data);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}
