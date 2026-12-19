//! NEST self-update: check Zexyen/NEST releases, download the matching package,
//! verify its SHA-256 and swap it in for the running AppImage or binary.

use crate::launcher::NEST_VERSION;
use crate::releases::{self, ReleaseInfo};
use crate::platform;
use flate2::read::GzDecoder;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;

pub const NEST_REPO: &str = "Zexyen/NEST";

#[derive(Debug, Clone, Default)]
struct State {
    status: String,
    busy: bool,
    latest: Option<ReleaseInfo>,
    downloaded: u64,
    total: u64,
    message: String,
}

#[derive(Default)]
pub struct SelfUpdate {
    state: Mutex<State>,
}

/// What we are replacing: the AppImage file itself, or the bare binary. Resolved once at
/// startup, because after the swap /proc/self/exe reads "<path> (deleted)".
fn install_target() -> Option<(PathBuf, bool)> {
    static TARGET: OnceLock<Option<(PathBuf, bool)>> = OnceLock::new();
    TARGET
        .get_or_init(|| {
            let exe = std::env::current_exe().ok()?;
            if platform::PLATFORM == "linux" {
                // APPIMAGE is inherited by anything started from another AppImage, so only trust
                // it when we are running from inside that AppImage's mount.
                let appdir = std::env::var_os("APPDIR").map(PathBuf::from);
                let appimage = std::env::var_os("APPIMAGE").map(PathBuf::from);
                if let (Some(dir), Some(img)) = (appdir, appimage) {
                    if !dir.as_os_str().is_empty() && exe.starts_with(&dir) && img.is_file() {
                        return Some((img, true));
                    }
                }
            }
            Some((exe, false))
        })
        .clone()
}

/// The asset platform key for select_release.
fn asset_platform(is_appimage: bool) -> &'static str {
    if is_appimage {
        "linux-appimage"
    } else {
        platform::PLATFORM
    }
}

fn tmp_path(target: &Path, suffix: &str) -> PathBuf {
    let mut s = target.as_os_str().to_os_string();
    s.push(suffix);
    PathBuf::from(s)
}

/// Remove the previous binary left behind by a Windows update (it can't be deleted while running).
pub fn cleanup_old() {
    let Some((target, _)) = install_target() else { return };
    let _ = fs::remove_file(tmp_path(&target, ".update.tmp"));
    let old = tmp_path(&target, ".old");
    if old.exists() {
        // Right after a restart the previous process may still hold nest.exe.old open.
        thread::spawn(move || {
            for _ in 0..30 {
                if fs::remove_file(&old).is_ok() || !old.exists() {
                    break;
                }
                thread::sleep(std::time::Duration::from_secs(1));
            }
        });
    }
}

/// Pull the launcher binary out of a release archive.
pub fn extract_binary(asset_name: &str, data: &[u8]) -> Result<Vec<u8>, String> {
    let lower = asset_name.to_ascii_lowercase();
    if lower.ends_with(".appimage") {
        return Ok(data.to_vec());
    }
    if lower.ends_with(".zip") {
        let mut zf = zip::ZipArchive::new(std::io::Cursor::new(data)).map_err(|e| e.to_string())?;
        for i in 0..zf.len() {
            let mut entry = zf.by_index(i).map_err(|e| e.to_string())?;
            let name = entry.name().replace('\\', "/");
            if entry.is_file() && name.rsplit('/').next().is_some_and(|n| n.eq_ignore_ascii_case("nest.exe")) {
                let mut out = Vec::new();
                entry.read_to_end(&mut out).map_err(|e| e.to_string())?;
                return Ok(out);
            }
        }
        return Err("Update package does not contain nest.exe.".into());
    }
    if lower.ends_with(".tar.gz") {
        let mut tf = tar::Archive::new(GzDecoder::new(data));
        for entry in tf.entries().map_err(|e| e.to_string())? {
            let mut entry = entry.map_err(|e| e.to_string())?;
            if !entry.header().entry_type().is_file() {
                continue;
            }
            let path = entry.path().map_err(|e| e.to_string())?.to_path_buf();
            if path.file_name().and_then(|n| n.to_str()) == Some("nest") {
                let mut out = Vec::new();
                entry.read_to_end(&mut out).map_err(|e| e.to_string())?;
                return Ok(out);
            }
        }
        return Err("Update package does not contain the nest binary.".into());
    }
    Err(format!("Unsupported update package {asset_name}."))
}

/// Write `bin` next to `target` and swap it in. A running binary can be replaced by rename on
/// Unix; on Windows it has to be moved aside first.
pub fn replace_binary(target: &Path, bin: &[u8]) -> Result<(), String> {
    let tmp = tmp_path(target, ".update.tmp");
    let write = || -> std::io::Result<()> {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bin)?;
        f.sync_all()
    };
    if let Err(e) = write() {
        let _ = fs::remove_file(&tmp);
        return Err(format!("Can't write to {}: {e}", target.display()));
    }
    platform::set_executable(&tmp);
    if platform::PLATFORM == "windows" {
        let old = tmp_path(target, ".old");
        let _ = fs::remove_file(&old);
        fs::rename(target, &old).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            format!("Can't replace {}: {e}", target.display())
        })?;
        if let Err(e) = fs::rename(&tmp, target) {
            let _ = fs::rename(&old, target);
            let _ = fs::remove_file(&tmp);
            return Err(format!("Can't replace {}: {e}", target.display()));
        }
    } else if let Err(e) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("Can't replace {}: {e}", target.display()));
    }
    Ok(())
}

impl SelfUpdate {
    fn set(&self, f: impl FnOnce(&mut State)) {
        f(&mut self.state.lock().unwrap());
    }

    pub fn state_json(&self) -> Value {
        let s = self.state.lock().unwrap();
        let available = s.status == "available" || (s.status == "error" && s.latest.is_some());
        json!({
            "status": if s.status.is_empty() { "idle" } else { s.status.as_str() },
            "busy": s.busy,
            "current_version": NEST_VERSION,
            "available": available,
            "latest_version": s.latest.as_ref().map(|l| l.version.as_str()),
            "latest_notes": s.latest.as_ref().map(|l| l.notes.clone()).unwrap_or_default(),
            "release_url": s.latest.as_ref().map(|l| l.page_url.as_str()),
            "downloaded": s.downloaded,
            "total": s.total,
            "message": s.message,
        })
    }

    fn begin(&self, status: &str, message: &str) -> bool {
        let mut s = self.state.lock().unwrap();
        if s.busy || s.status == "ready" {
            return false;
        }
        s.busy = true;
        s.status = status.into();
        s.message = message.into();
        true
    }

    pub fn check(self: &Arc<Self>) {
        if !self.begin("checking", "Checking GitHub for NEST updates...") {
            return;
        }
        let me = Arc::clone(self);
        thread::spawn(move || {
            let res = me.fetch_latest();
            me.set(|s| {
                s.busy = false;
                match res {
                    Err(e) => {
                        s.status = "error".into();
                        s.message = format!("Could not check for NEST updates: {e}");
                    }
                    Ok(picked) => {
                        s.latest = picked.release.clone();
                        match picked.release {
                            Some(r) if picked.update_available && r.download_url.is_some() => {
                                s.status = "available".into();
                                s.message = format!("NEST v{} is available.", r.version);
                            }
                            _ => {
                                s.latest = None;
                                s.status = "up_to_date".into();
                                s.message = format!("NEST is up to date (v{NEST_VERSION}).");
                            }
                        }
                    }
                }
            });
        });
    }

    fn fetch_latest(&self) -> Result<releases::SelectedRelease, String> {
        if !cfg!(target_arch = "x86_64") {
            return Err("Self-update only ships x64 packages; update this build from source.".into());
        }
        let (_, is_appimage) = install_target().ok_or("Can't find the NEST executable.")?;
        let url = format!("https://api.github.com/repos/{NEST_REPO}/releases?per_page=20");
        let ua = format!("NEST-Launcher/{NEST_VERSION}");
        let raw = releases::github_get_bytes(&url, &ua, true, 10, &github_token(), None)?;
        let val: Value = serde_json::from_slice(&raw).map_err(|e| format!("Invalid GitHub JSON: {e}"))?;
        let arr = val.as_array().ok_or("GitHub returned an unexpected response.")?;
        let stable: Vec<Value> = arr
            .iter()
            .filter(|r| !r.get("prerelease").and_then(Value::as_bool).unwrap_or(false))
            .cloned()
            .collect();
        Ok(releases::select_release(&stable, NEST_VERSION, "NEST", asset_platform(is_appimage)))
    }

    pub fn install(self: &Arc<Self>) -> Result<(), String> {
        let latest = {
            let s = self.state.lock().unwrap();
            // "error" covers a failed earlier install, so the user can retry.
            if s.status != "available" && s.status != "error" {
                return Err("No NEST update is available.".into());
            }
            s.latest.clone().ok_or("No NEST update is available.")?
        };
        if !self.begin("downloading", &format!("Downloading NEST v{}...", latest.version)) {
            return Err("NEST is already updating.".into());
        }
        let me = Arc::clone(self);
        thread::spawn(move || {
            let res = me.run_install(&latest);
            me.set(|s| {
                s.busy = false;
                match res {
                    Ok(()) => {
                        s.status = "ready".into();
                        s.message = format!("NEST v{} installed. Restart to finish.", latest.version);
                    }
                    Err(e) => {
                        s.status = "error".into();
                        s.message = format!("NEST update failed: {e}");
                    }
                }
            });
        });
        Ok(())
    }

    fn run_install(&self, rel: &ReleaseInfo) -> Result<(), String> {
        let (target, _) = install_target().ok_or("Can't find the NEST executable.")?;
        let ua = format!("NEST-Launcher/{NEST_VERSION}");
        let token = github_token();
        let mut url = rel.download_url.as_deref().ok_or("Release has no package for this platform.")?;
        // Private repos only serve assets through the API URL with a token.
        if !token.is_empty() {
            url = rel.asset_api_url.as_deref().unwrap_or(url);
        }
        let asset = rel.asset_name.as_deref().ok_or("Missing asset filename.")?;

        let mut data = Vec::with_capacity(rel.size as usize);
        releases::github_get(url, &ua, false, 60, &token, None, |chunk, len| {
            data.extend_from_slice(chunk);
            let got = data.len() as u64;
            self.set(|s| {
                s.downloaded = got;
                s.total = if len > 0 { len } else { rel.size };
            });
        })?;
        if rel.size > 0 && data.len() as u64 != rel.size {
            return Err(format!("Downloaded size mismatch ({} of {} bytes).", data.len(), rel.size));
        }

        self.set(|s| {
            s.status = "verifying".into();
            s.message = "Verifying SHA-256 checksum...".into();
        });
        let mut expected = rel.sha256.clone();
        if expected.is_empty() {
            let sums_url = if token.is_empty() { rel.checksums_url.as_deref() } else { rel.checksums_api.as_deref().or(rel.checksums_url.as_deref()) };
            if let Some(sums_url) = sums_url {
                let raw = releases::github_get_bytes(sums_url, &ua, false, 10, &token, None)?;
                expected = releases::parse_sha256sums(&String::from_utf8_lossy(&raw), asset);
            }
        }
        // We are about to replace our own executable, so an unverifiable package is refused.
        if expected.is_empty() {
            return Err("Release has no SHA-256 checksum to verify against.".into());
        }
        let actual: String = Sha256::digest(&data).iter().map(|b| format!("{b:02x}")).collect();
        if !actual.eq_ignore_ascii_case(&expected) {
            return Err("SHA-256 checksum mismatch. The download may be corrupted.".into());
        }

        self.set(|s| {
            s.status = "installing".into();
            s.message = format!("Installing NEST v{}...", rel.version);
        });
        let bin = extract_binary(asset, &data)?;
        replace_binary(&target, &bin)
    }

    pub fn ready_to_restart(&self) -> bool {
        self.state.lock().unwrap().status == "ready"
    }
}

fn github_token() -> String {
    crate::launcher::NestLauncher::github_token()
}

/// Start the freshly installed NEST. Called after the old window has closed so the
/// browser profile lock is free.
pub fn relaunch() {
    let Some((target, _)) = install_target() else { return };
    let cwd = target.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
    let mut cmd = std::process::Command::new(&target);
    cmd.current_dir(cwd).args(std::env::args_os().skip(1));
    // The new AppImage sets these up itself.
    for key in ["APPDIR", "APPIMAGE", "ARGV0", "OWD"] {
        cmd.env_remove(key);
    }
    if let Err(e) = cmd.spawn() {
        eprintln!("Could not restart NEST: {e}");
    }
}
