//! Core NEST launcher state: config, disc verification, unified settings sync,
//! GitHub release downloading/updating, cover/music discovery, and direct game launch.

use crate::assets;
use crate::disc::{self, DiscCheck};
use crate::ini::{self, ApiError};
use crate::platform;
use crate::releases::{self, ReleaseInfo};
use flate2::read::GzDecoder;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

pub const NEST_VERSION: &str = env!("CARGO_PKG_VERSION");
const TEXTURE_CAP: usize = 100_000;
const COVER_EXTS: &[&str] = &[".png", ".jpg", ".jpeg", ".webp"];
// Formats the native player decodes (Opus and AAC are not supported).
const MUSIC_EXTS: &[&str] = &[".ogg", ".mp3", ".wav", ".flac"];


#[derive(Debug, Clone)]
pub struct DownloadState {
    pub status: String,
    pub busy: bool,
    pub latest: Option<ReleaseInfo>,
    pub downloaded: u64,
    pub total: u64,
    pub message: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
struct TextureCacheEntry {
    dir: PathBuf,
    files: usize,
    at: f64,
    busy: bool,
}

#[derive(Debug, Clone)]
struct ScanStatus {
    busy: bool,
    last_found: usize,
    message: String,
}

type DiscCacheKey = (String, String, u64, u128);

struct Inner {
    config: Value,
    disc_cache: HashMap<DiscCacheKey, DiscCheck>,
    /// Disc images being verified in the background for `state()`.
    disc_checking: HashSet<DiscCacheKey>,
    game_procs: HashMap<String, Child>,
    textures: HashMap<String, TextureCacheEntry>,
    scan_status: ScanStatus,
    downloads: HashMap<String, DownloadState>,
}

pub struct NestLauncher {
    pub data_dir: PathBuf,
    pub config_path: PathBuf,
    pub work_dir: PathBuf,
    pub covers_dir: PathBuf,
    pub music_dir: PathBuf,
    pub eras: Vec<Value>,
    pub titles: Vec<Value>,
    pub titles_by_id: HashMap<String, Value>,
    pub settings_catalog: Value,
    pub self_update: Arc<crate::selfupdate::SelfUpdate>,
    download_cancels: HashMap<String, Arc<AtomicBool>>,
    inner: Mutex<Inner>,
}

impl NestLauncher {
    pub fn new(data_dir: Option<PathBuf>) -> std::io::Result<Arc<Self>> {
        let data_dir = match data_dir {
            Some(p) => {
                if p.is_absolute() {
                    p
                } else {
                    std::env::current_dir()?.join(p)
                }
            }
            None => platform::default_data_dir(),
        };
        let work_dir = data_dir.join("work");
        let covers_dir = data_dir.join("covers");
        let music_dir = data_dir.join("music");
        let config_path = data_dir.join("config.json");

        fs::create_dir_all(&data_dir)?;
        fs::create_dir_all(&work_dir)?;
        fs::create_dir_all(&covers_dir)?;
        fs::create_dir_all(&music_dir)?;

        let cat: Value = serde_json::from_str(assets::CATALOG_JSON)
            .expect("embedded catalog.json must be valid JSON");
        let eras = cat
            .get("eras")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let titles = cat
            .get("titles")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut titles_by_id = HashMap::new();
        let mut downloads = HashMap::new();
        let mut download_cancels = HashMap::new();
        let mut shared_cancels: HashMap<String, Arc<AtomicBool>> = HashMap::new();

        for t in &titles {
            let tid = t.get("id").and_then(Value::as_str).unwrap_or("").to_string();
            let cancel_key = t
                .get("install_dir")
                .and_then(Value::as_str)
                .unwrap_or(&tid)
                .to_string();
            let has_rel = t.get("release").is_some_and(|v| !v.is_null());
            titles_by_id.insert(tid.clone(), t.clone());
            let cancel = shared_cancels
                .entry(cancel_key)
                .or_insert_with(|| Arc::new(AtomicBool::new(false)));
            download_cancels.insert(tid.clone(), Arc::clone(cancel));
            downloads.insert(
                tid,
                DownloadState {
                    status: "idle".into(),
                    busy: false,
                    latest: None,
                    downloaded: 0,
                    total: 0,
                    message: if has_rel {
                        "Ready to check GitHub.".into()
                    } else {
                        String::new()
                    },
                    error: None,
                },
            );
        }

        let settings_catalog: Value = serde_json::from_str(assets::SETTINGS_JSON)
            .expect("embedded settings.json must be valid JSON");

        let config = Self::load_config(&config_path);

        Ok(Arc::new(Self {
            data_dir,
            config_path,
            work_dir,
            covers_dir,
            music_dir,
            eras,
            titles,
            titles_by_id,
            settings_catalog,
            self_update: Arc::default(),
            download_cancels,
            inner: Mutex::new(Inner {
                config,
                disc_cache: HashMap::new(),
                disc_checking: HashSet::new(),
                game_procs: HashMap::new(),
                textures: HashMap::new(),
                scan_status: ScanStatus {
                    busy: false,
                    last_found: 0,
                    message: String::new(),
                },
                downloads,
            }),
        }))
    }

    fn load_config(path: &Path) -> Value {
        let mut cfg = json!({
            "disc_folder": "",
            "unified_settings": {},
            "games": {},
        });
        if let Ok(bytes) = fs::read(path) {
            if let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(&bytes) {
                if let Some(base) = cfg.as_object_mut() {
                    for (k, v) in map {
                        base.insert(k, v);
                    }
                }
            }
        }
        if let Some(base) = cfg.as_object_mut() {
            if !base.get("unified_settings").is_some_and(Value::is_object) {
                base.insert("unified_settings".into(), json!({}));
            }
            if !base.get("games").is_some_and(Value::is_object) {
                base.insert("games".into(), json!({}));
            }
        }
        cfg
    }

    fn save_config(&self, cfg: &Value) -> Result<(), ApiError> {
        fs::create_dir_all(&self.data_dir)
            .map_err(|e| ApiError::new(500, format!("Could not create data dir: {e}")))?;
        let data = serde_json::to_vec_pretty(cfg)
            .map_err(|e| ApiError::new(500, format!("Could not serialize config: {e}")))?;
        let mut nonce = [0u8; 8];
        let _ = getrandom::getrandom(&mut nonce);
        let hex: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
        let tmp = self.data_dir.join(format!(".config.{hex}.tmp"));
        let res = (|| {
            let mut f = File::create(&tmp)?;
            f.write_all(&data)?;
            f.sync_all()?;
            Ok::<(), std::io::Error>(())
        })();
        if let Err(e) = res {
            let _ = fs::remove_file(&tmp);
            return Err(ApiError::new(500, format!("Could not write config: {e}")));
        }
        if let Err(e) = fs::rename(&tmp, &self.config_path) {
            let _ = fs::remove_file(&tmp);
            return Err(ApiError::new(500, format!("Could not save config: {e}")));
        }
        Ok(())
    }

    fn ensure_game_cfg<'a>(cfg: &'a mut Value, game_id: &str) -> &'a mut Map<String, Value> {
        let games = cfg
            .as_object_mut()
            .unwrap()
            .entry("games")
            .or_insert_with(|| json!({}));
        if !games.is_object() {
            *games = json!({});
        }
        let entry = games
            .as_object_mut()
            .unwrap()
            .entry(game_id.to_string())
            .or_insert_with(|| json!({}));
        if !entry.is_object() {
            *entry = json!({});
        }
        let obj = entry.as_object_mut().unwrap();
        obj.entry("use_unified_settings").or_insert_with(|| json!(true));
        obj.entry("play_seconds").or_insert_with(|| json!(0));
        obj
    }

    fn get_game_cfg<'a>(cfg: &'a Value, game_id: &str) -> Option<&'a Map<String, Value>> {
        cfg.get("games")?.get(game_id)?.as_object()
    }

    pub fn require_title(&self, game_id: Option<&str>) -> Result<Value, ApiError> {
        match game_id {
            Some(id) => self
                .titles_by_id
                .get(id)
                .cloned()
                .ok_or_else(|| ApiError::new(404, format!("Unknown game id '{id}'."))),
            None => Err(ApiError::new(404, "Unknown game id None.")),
        }
    }

    pub fn game_root(&self, game_id: &str) -> PathBuf {
        let dir = self
            .titles_by_id
            .get(game_id)
            .and_then(|t| t.get("install_dir"))
            .and_then(Value::as_str)
            .unwrap_or(game_id);
        self.data_dir.join("games").join(dir)
    }

    pub fn game_bin_dir(&self, game_id: &str) -> PathBuf {
        self.game_root(game_id).join("bin")
    }

    pub fn game_data_dir(&self, game_id: &str) -> PathBuf {
        self.game_root(game_id).join("data")
    }

    pub fn game_settings_path(&self, game_id: &str) -> PathBuf {
        self.game_data_dir(game_id).join("pc_settings.ini")
    }

    pub fn game_pid_path(&self, game_id: &str) -> PathBuf {
        self.work_dir.join(format!("{game_id}.pid"))
    }

    fn disc_setting_key(title: &Value) -> String {
        if let Some(key) = title
            .get("disc_setting")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            return key.to_string();
        }
        if let Some(lt) = title
            .get("launch_title")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            return format!("disc_{lt}");
        }
        "disc".to_string()
    }

    fn title_name<'a>(&'a self, game_id: &'a str) -> &'a str {
        self.titles_by_id
            .get(game_id)
            .and_then(|t| t.get("name"))
            .and_then(Value::as_str)
            .unwrap_or(game_id)
    }

    fn shared_install_ids(&self, game_id: &str) -> Vec<String> {
        let root = self.game_root(game_id);
        let mut ids: Vec<String> = self
            .titles
            .iter()
            .filter_map(|t| t.get("id").and_then(Value::as_str))
            .filter(|id| self.game_root(id) == root)
            .map(String::from)
            .collect();
        if !ids.iter().any(|id| id == game_id) {
            ids.push(game_id.to_string());
        }
        ids
    }

    fn shared_release_ids(&self, game_id: &str) -> Vec<String> {
        fn release_identity(t: &Value) -> Option<(&str, &str)> {
            let r = t.get("release")?.as_object()?;
            Some((
                r.get("github").and_then(Value::as_str).unwrap_or(""),
                r.get("name").and_then(Value::as_str).unwrap_or(""),
            ))
        }
        let Some(target) = self.titles_by_id.get(game_id).and_then(release_identity) else {
            return vec![game_id.to_string()];
        };
        let mut ids: Vec<String> = self
            .shared_install_ids(game_id)
            .into_iter()
            .filter(|id| self.titles_by_id.get(id).and_then(release_identity) == Some(target))
            .collect();
        if !ids.iter().any(|id| id == game_id) {
            ids.push(game_id.to_string());
        }
        ids
    }

    fn shared_use_unified_locked(&self, cfg: &Value, game_id: &str) -> bool {
        self.shared_install_ids(game_id).into_iter().all(|sid| {
            Self::get_game_cfg(cfg, &sid)
                .and_then(|g| g.get("use_unified_settings"))
                .and_then(Value::as_bool)
                .unwrap_or(true)
        })
    }

    fn shared_installed_version(&self, cfg: &Value, game_id: &str) -> String {
        let get = |id: &str| {
            Self::get_game_cfg(cfg, id)
                .and_then(|g| g.get("installed_version"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(String::from)
        };
        if let Some(v) = get(game_id) {
            return v;
        }
        for sid in self.shared_install_ids(game_id) {
            if sid != game_id {
                if let Some(v) = get(&sid) {
                    return v;
                }
            }
        }
        String::new()
    }

    fn running_install_sibling_locked(&self, inner: &mut Inner, game_id: &str) -> Option<String> {
        if self.is_game_running_locked(inner, game_id) {
            return Some(game_id.to_string());
        }
        self.shared_install_ids(game_id)
            .into_iter()
            .find(|sid| sid != game_id && self.is_game_running_locked(inner, sid))
    }

    pub fn find_game_exe_with_cfg(&self, cfg: &Value, game_id: &str) -> Option<PathBuf> {
        let title = self.titles_by_id.get(game_id)?;
        if let Some(ov) = Self::get_game_cfg(cfg, game_id)
            .and_then(|g| g.get("exe_override"))
            .and_then(Value::as_str)
        {
            let p = PathBuf::from(ov);
            if p.is_file() {
                return Some(p);
            }
        }
        for sid in self.shared_install_ids(game_id) {
            if sid == game_id {
                continue;
            }
            if let Some(ov) = Self::get_game_cfg(cfg, &sid)
                .and_then(|g| g.get("exe_override"))
                .and_then(Value::as_str)
            {
                let p = PathBuf::from(ov);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
        let bin_dir = self.game_bin_dir(game_id);
        if !bin_dir.is_dir() {
            return None;
        }
        let mut cands: Vec<String> = title
            .get("release")
            .and_then(|r| r.get("binaries"))
            .and_then(|b| b.get(platform::PLATFORM))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        if let Some(target) = title.get("target").and_then(Value::as_str) {
            cands.push(if platform::PLATFORM == "windows" {
                format!("{target}.exe")
            } else {
                target.to_string()
            });
        }
        for name in cands {
            let p = bin_dir.join(&name);
            if p.is_file() {
                return Some(p);
            }
        }
        if platform::PLATFORM == "linux" {
            if let Ok(entries) = fs::read_dir(&bin_dir) {
                let mut names: Vec<String> = entries
                    .filter_map(|e| e.ok())
                    .filter_map(|e| e.file_name().into_string().ok())
                    .collect();
                names.sort();
                for name in names {
                    if name.to_ascii_lowercase().ends_with(".appimage") {
                        let p = bin_dir.join(&name);
                        if p.is_file() {
                            return Some(p);
                        }
                    }
                }
            }
        }
        None
    }

    #[cfg(test)]
    pub fn find_game_exe(&self, game_id: &str) -> Option<PathBuf> {
        let inner = self.inner.lock().unwrap();
        self.find_game_exe_with_cfg(&inner.config, game_id)
    }

    pub fn downloads_busy(&self) -> bool {
        self.inner.lock().unwrap().downloads.values().any(|d| d.busy)
    }

    fn is_game_running_locked(&self, inner: &mut Inner, game_id: &str) -> bool {
        if let Some(proc) = inner.game_procs.get_mut(game_id) {
            match proc.try_wait() {
                Ok(None) => return true,
                _ => {
                    inner.game_procs.remove(game_id);
                }
            }
        }
        let pid = platform::read_pid(&self.game_pid_path(game_id));
        let exe = self.find_game_exe_with_cfg(&inner.config, game_id);
        match (pid, exe) {
            (Some(p), Some(e)) => {
                let pexe = platform::process_exe(p);
                platform::same_file(pexe.as_deref(), Some(e.as_path()))
            }
            _ => false,
        }
    }

    pub fn game_texture_dir(
        &self,
        cfg: &Value,
        game_id: &str,
        values: &BTreeMap<String, String>,
    ) -> PathBuf {
        if let Some(custom) = values
            .get("texture_pack_dir")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            let p = PathBuf::from(custom);
            if p.is_absolute() {
                return p;
            }
            let base = self
                .find_game_exe_with_cfg(cfg, game_id)
                .and_then(|e| e.parent().map(Path::to_path_buf))
                .unwrap_or_else(|| self.game_data_dir(game_id));
            return base.join(p);
        }
        self.game_data_dir(game_id).join("texture pack")
    }

    /// Where a port that takes the game off the disc itself (VENIDE) keeps its files and saves, and whether it has
    /// everything to start. It looks beside and above its program first, and an AppImage uses the user's data folder.
    fn own_setup(&self, cfg: &Value, game_id: &str) -> Option<(PathBuf, bool)> {
        let title = self.titles_by_id.get(game_id)?;
        let sub = title.get("own_setup")?.as_str()?;
        let exe = self
            .find_game_exe_with_cfg(cfg, game_id)
            .unwrap_or_else(|| self.game_bin_dir(game_id).join("none"));
        let home = if platform::PLATFORM == "windows" {
            exe.parent()?.to_path_buf()
        } else {
            platform::xdg_data_home().join(title.get("install_dir")?.as_str()?)
        };
        let dir = exe
            .ancestors()
            .skip(1)
            .map(|above| above.join(sub))
            .find(|dir| dir.join("assets/default.xex").is_file())
            .unwrap_or_else(|| home.join(sub));
        let ready = ["default.xex", "default.xexp"].iter().all(|f| dir.join("assets").join(f).is_file());
        Some((dir, ready))
    }

    // -- cover / music discovery (user overrides > data_dir > disc sidecar > embedded)

    pub fn find_cover_file(&self, game_id: &str) -> Option<PathBuf> {
        let inner = self.inner.lock().unwrap();
        let gcfg = Self::get_game_cfg(&inner.config, game_id);
        if let Some(explicit) = gcfg.and_then(|g| g.get("cover_path")).and_then(Value::as_str) {
            let p = PathBuf::from(explicit);
            if p.is_file() {
                return Some(p);
            }
        }
        for ext in COVER_EXTS {
            let p = self.covers_dir.join(format!("{game_id}{ext}"));
            if p.is_file() {
                return Some(p);
            }
        }
        if let Some(disc_path) = gcfg.and_then(|g| g.get("disc_path")).and_then(Value::as_str) {
            let dp = Path::new(disc_path);
            let stem = dp.with_extension("");
            for ext in COVER_EXTS {
                let mut s = stem.as_os_str().to_os_string();
                s.push(ext);
                let cand = PathBuf::from(s);
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
        None
    }

    pub fn find_music_file(&self, game_id: &str) -> Option<PathBuf> {
        let inner = self.inner.lock().unwrap();
        let gcfg = Self::get_game_cfg(&inner.config, game_id);
        if let Some(explicit) = gcfg.and_then(|g| g.get("music_path")).and_then(Value::as_str) {
            let p = PathBuf::from(explicit);
            if p.is_file() {
                return Some(p);
            }
        }
        for ext in MUSIC_EXTS {
            let p = self.music_dir.join(format!("{game_id}{ext}"));
            if p.is_file() {
                return Some(p);
            }
        }
        None
    }

    // -- disc verification

    #[cfg(test)]
    pub(crate) fn seed_verified_disc_for_test(&self, game_id: &str, path: &Path, info: DiscCheck) {
        let meta = fs::metadata(path).unwrap();
        let key = (
            game_id.to_string(),
            path.to_string_lossy().into_owned(),
            meta.len(),
            platform::file_mtime_ns(path),
        );
        let mut inner = self.inner.lock().unwrap();
        let g = Self::ensure_game_cfg(&mut inner.config, game_id);
        g.insert(
            "disc_path".into(),
            json!(path.to_string_lossy()),
        );
        inner.disc_cache.insert(key, info);
    }

    fn disc_key(game_id: &str, path: &Path) -> Option<DiscCacheKey> {
        let meta = fs::metadata(path).ok()?;
        Some((game_id.to_string(), path.to_string_lossy().into_owned(), meta.len(), platform::file_mtime_ns(path)))
    }

    /// Verify (or recall) the game's disc image. This can hash a whole ELF off the disc.
    pub fn game_disc(&self, game_id: &str) -> Result<DiscCheck, ApiError> {
        self.disc_for(game_id, None)
    }

    /// With `background`, a cache miss starts the check on another thread and returns a
    /// "checking" placeholder, so `state()` never blocks the UI on disc I/O.
    fn disc_for(&self, game_id: &str, background: Option<&Arc<Self>>) -> Result<DiscCheck, ApiError> {
        let title = self.require_title(Some(game_id))?;
        let (path_opt, key_opt) = {
            let inner = self.inner.lock().unwrap();
            if let Some((_, ready)) = self.own_setup(&inner.config, game_id) {
                let app_name = title["release"]["app_name"].as_str().unwrap_or(game_id);
                return Ok(DiscCheck {
                    path: None,
                    status: if ready { "verified" } else { "first_run" }.into(),
                    size: None,
                    boot: title.get("serial").and_then(Value::as_str).filter(|_| ready).map(String::from),
                    region: None,
                    sha256: None,
                    message: if ready {
                        format!("{app_name} has this game's files, so it doesn't need the disc image any more.")
                    } else {
                        format!("{app_name} asks for your Xbox 360 disc image (.iso) and title update when you launch it.")
                    },
                });
            }
            let mut p = Self::get_game_cfg(&inner.config, game_id)
                .and_then(|g| g.get("disc_path"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from);
            if p.is_none() && title.get("release").is_some_and(|v| !v.is_null()) {
                let vals = ini::read_settings(&self.game_settings_path(game_id));
                let disc_key = Self::disc_setting_key(&title);
                p = vals
                    .get(&disc_key)
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from);
            }
            let p = p.map(|pb| {
                if pb.is_absolute() {
                    pb
                } else {
                    std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")).join(pb)
                }
            });
            let key = p.as_ref().and_then(|pb| Self::disc_key(game_id, pb));
            if let Some(ref k) = key {
                if let Some(cached) = inner.disc_cache.get(k) {
                    return Ok(cached.clone());
                }
            }
            (p, key)
        };

        let plat = title.get("plat").and_then(Value::as_str).unwrap_or("PS2");
        let exec = title.get("executable").and_then(Value::as_str);
        let sha = title.get("executable_sha256").and_then(Value::as_str);
        let alts: Vec<String> = title
            .get("alt_executables")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
            .unwrap_or_default();

        if let (Some(me), Some(k), Some(path)) = (background, key_opt.clone(), path_opt.clone()) {
            let shown = path.to_string_lossy().into_owned();
            if me.inner.lock().unwrap().disc_checking.insert(k.clone()) {
                let me = Arc::clone(me);
                let (plat, exec, sha) = (plat.to_string(), exec.map(String::from), sha.map(String::from));
                thread::spawn(move || {
                    let info = disc::check_disc(Some(path.as_path()), &plat, exec.as_deref(), sha.as_deref(), &alts);
                    let mut inner = me.inner.lock().unwrap();
                    inner.disc_checking.remove(&k);
                    inner.disc_cache.insert(k, info);
                });
            }
            return Ok(DiscCheck {
                path: Some(shown),
                status: "checking".into(),
                size: None,
                boot: None,
                region: None,
                sha256: None,
                message: "Checking disc image...".into(),
            });
        }

        let info = disc::check_disc(path_opt.as_deref(), plat, exec, sha, &alts);
        if let Some(k) = key_opt {
            self.inner.lock().unwrap().disc_cache.insert(k, info.clone());
        }
        Ok(info)
    }

    fn texture_files(self: &Arc<Self>, game_id: &str, folder: &Path) -> usize {
        let now = platform::unix_secs();
        let should_spawn = {
            let mut inner = self.inner.lock().unwrap();
            let entry = inner.textures.entry(game_id.to_string()).or_insert(TextureCacheEntry {
                dir: PathBuf::new(),
                files: 0,
                at: 0.0,
                busy: false,
            });
            let stale = entry.dir != folder || now - entry.at > 5.0;
            if !entry.busy && stale {
                entry.busy = true;
                true
            } else {
                false
            }
        };
        if should_spawn {
            let me = Arc::clone(self);
            let gid = game_id.to_string();
            let dir = folder.to_path_buf();
            thread::spawn(move || {
                let mut count = 0usize;
                fn walk(d: &Path, c: &mut usize) {
                    if *c >= TEXTURE_CAP {
                        return;
                    }
                    let Ok(rd) = fs::read_dir(d) else { return };
                    for e in rd.flatten() {
                        let p = e.path();
                        if p.is_dir() {
                            walk(&p, c);
                        } else if let Some(ext) = p.extension().and_then(|s| s.to_str()) {
                            if ext.eq_ignore_ascii_case("png") || ext.eq_ignore_ascii_case("dds") {
                                *c += 1;
                                if *c >= TEXTURE_CAP {
                                    return;
                                }
                            }
                        }
                    }
                }
                if dir.is_dir() {
                    walk(&dir, &mut count);
                }
                let mut inner = me.inner.lock().unwrap();
                inner.textures.insert(
                    gid,
                    TextureCacheEntry {
                        dir,
                        files: count.min(TEXTURE_CAP),
                        at: platform::unix_secs(),
                        busy: false,
                    },
                );
            });
        }
        let inner = self.inner.lock().unwrap();
        inner
            .textures
            .get(game_id)
            .filter(|e| e.dir == folder)
            .map(|e| e.files)
            .unwrap_or(0)
    }

    // -- unified settings sync

    fn adapt_setting_for_game(&self, title: &Value, key: &str, value: &str) -> Option<String> {
        let rows = ini::catalog_rows(&self.settings_catalog, platform::PLATFORM);
        let row = rows.get(key)?;
        if !ini::is_unified_row(row) {
            return None;
        }
        if let Some(games) = row.get("games").and_then(Value::as_array) {
            let tid = title.get("id").and_then(Value::as_str).unwrap_or("");
            if !games.iter().any(|g| g.as_str() == Some(tid)) {
                return None;
            }
        }
        if !ini::supports_setting(title, key) {
            return None;
        }
        if ini::supported_values(title, key).is_some_and(|sup| !sup.iter().any(|v| v.as_str() == Some(value))) {
            return Some(if key == "audio_mode" { "stereo" } else { "4x" }.into());
        }
        Some(value.to_string())
    }

    fn sync_game_ini_locked(&self, inner: &mut Inner, game_id: &str) -> Result<bool, ApiError> {
        let title = self.require_title(Some(game_id))?;
        if !title.get("release").is_some_and(|v| !v.is_null()) || title.get("own_setup").is_some() {
            return Ok(false);
        }
        if self.running_install_sibling_locked(inner, game_id).is_some() {
            return Ok(false);
        }
        if !self.shared_use_unified_locked(&inner.config, game_id) {
            return Ok(false);
        }

        let ini_path = self.game_settings_path(game_id);
        let mut values = ini::read_settings(&ini_path);
        let unified = inner
            .config
            .get("unified_settings")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let rows = ini::catalog_rows(&self.settings_catalog, platform::PLATFORM);
        for (key, row) in rows {
            if !ini::is_unified_row(row) {
                continue;
            }
            if let Some(val_str) = unified.get(&key).and_then(Value::as_str) {
                if let Some(adapted) = self.adapt_setting_for_game(&title, &key, val_str) {
                    values.insert(key, adapted);
                }
            } else {
                values.remove(&key);
            }
        }
        values.insert("update_check".into(), "off".into());
        for sid in self.shared_install_ids(game_id) {
            if let Some(sib_title) = self.titles_by_id.get(&sid) {
                if let Some(dp) = Self::get_game_cfg(&inner.config, &sid)
                    .and_then(|g| g.get("disc_path"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    values.insert(Self::disc_setting_key(sib_title), dp.to_string());
                }
            }
        }
        if game_id == "aa" && values.get("ac2_save_dir").map_or(true, String::is_empty) {
            let phobos_mc = self.game_data_dir("ac2").join("memcard");
            if phobos_mc.is_dir() {
                values.insert("ac2_save_dir".into(), phobos_mc.to_string_lossy().into_owned());
            }
        }
        ini::write_settings(&ini_path, &values)
            .map_err(|e| ApiError::new(500, format!("Could not write settings: {e}")))?;
        Ok(true)
    }

    fn sync_all_games_locked(&self, inner: &mut Inner) -> Result<Value, ApiError> {
        let mut synced = Vec::new();
        let mut skipped = Vec::new();
        let mut synced_roots: HashMap<PathBuf, bool> = HashMap::new();
        for t in &self.titles {
            if !t.get("release").is_some_and(|v| !v.is_null()) {
                continue;
            }
            let tid = t.get("id").and_then(Value::as_str).unwrap_or("");
            let root = self.game_root(tid);
            let ok = match synced_roots.get(&root) {
                Some(&prev) => prev,
                None => {
                    let res = self.sync_game_ini_locked(inner, tid)?;
                    synced_roots.insert(root, res);
                    res
                }
            };
            if ok {
                synced.push(tid.to_string());
            } else {
                skipped.push(tid.to_string());
            }
        }
        Ok(json!({ "synced": synced, "skipped": skipped }))
    }

    pub fn sync_all_games(&self) -> Result<Value, ApiError> {
        let mut inner = self.inner.lock().unwrap();
        self.sync_all_games_locked(&mut inner)
    }

    pub fn set_unified_setting(&self, body: &Value) -> Result<Value, ApiError> {
        let key = body.get("key").and_then(Value::as_str);
        let value = body.get("value");
        ini::validate_setting(&self.settings_catalog, key, value, platform::PLATFORM)?;
        let key = key.unwrap();
        let rows = ini::catalog_rows(&self.settings_catalog, platform::PLATFORM);
        let row = rows[key];
        if !ini::is_unified_row(row) {
            let label = row.get("label").and_then(Value::as_str).unwrap_or(key);
            return Err(ApiError::new(
                400,
                format!("{label} is configured per game rather than globally."),
            ));
        }

        let mut inner = self.inner.lock().unwrap();
        {
            let uni = inner
                .config
                .as_object_mut()
                .unwrap()
                .entry("unified_settings")
                .or_insert_with(|| json!({}));
            if !uni.is_object() {
                *uni = json!({});
            }
            let map = uni.as_object_mut().unwrap();
            match value.and_then(Value::as_str) {
                Some(s) => {
                    map.insert(key.to_string(), Value::String(ini::trim_ws(s).to_string()));
                }
                None => {
                    map.remove(key);
                }
            }
        }
        self.save_config(&inner.config)?;
        let sync = self.sync_all_games_locked(&mut inner)?;
        Ok(json!({
            "unified_settings": inner.config.get("unified_settings").cloned().unwrap_or_else(|| json!({})),
            "sync": sync,
        }))
    }

    pub fn reset_unified_tab(&self, body: &Value) -> Result<Value, ApiError> {
        let tab_id = body.get("tab").and_then(Value::as_str).unwrap_or("");
        let reset_all = tab_id.is_empty() || tab_id == "unified" || tab_id == "all";
        let target_tabs: Vec<&Value> = if reset_all {
            self.settings_catalog
                .get("tabs")
                .and_then(Value::as_array)
                .map(|tabs| tabs.iter().collect())
                .unwrap_or_default()
        } else {
            let tab = self
                .settings_catalog
                .get("tabs")
                .and_then(Value::as_array)
                .and_then(|tabs| tabs.iter().find(|t| t.get("id").and_then(Value::as_str) == Some(tab_id)))
                .ok_or_else(|| ApiError::new(400, format!("There's no settings tab called '{tab_id}'.")))?;
            vec![tab]
        };

        let mut inner = self.inner.lock().unwrap();
        {
            let map = inner
                .config
                .as_object_mut()
                .unwrap()
                .entry("unified_settings")
                .or_insert_with(|| json!({}))
                .as_object_mut()
                .unwrap();
            for tab in target_tabs {
                if let Some(rows) = tab.get("rows").and_then(Value::as_array) {
                    for row in rows {
                        if row.get("screen").is_none() && ini::is_unified_row(row) {
                            if let Some(k) = row.get("key").and_then(Value::as_str) {
                                map.remove(k);
                            }
                        }
                    }
                }
            }
        }
        self.save_config(&inner.config)?;
        let sync = self.sync_all_games_locked(&mut inner)?;
        Ok(json!({
            "unified_settings": inner.config.get("unified_settings").cloned().unwrap_or_else(|| json!({})),
            "sync": sync,
        }))
    }

    fn game_settings_object_locked(&self, inner: &mut Inner, game_id: &str) -> Value {
        let ini_path = self.game_settings_path(game_id);
        let vals = ini::read_settings(&ini_path);
        let use_uni = self.shared_use_unified_locked(&inner.config, game_id);
        let locked = self.running_install_sibling_locked(inner, game_id).is_some();
        json!({
            "path": ini_path.to_string_lossy(),
            "values": vals,
            "locked": locked,
            "use_unified": use_uni,
        })
    }

    pub fn set_game_setting(&self, body: &Value) -> Result<Value, ApiError> {
        let game_id = body.get("game").and_then(Value::as_str);
        let key = body.get("key").and_then(Value::as_str);
        let value = body.get("value");
        let title = self.require_title(game_id)?;
        let game_id = game_id.unwrap();
        let name = title.get("name").and_then(Value::as_str).unwrap_or(game_id);
        if !title.get("release").is_some_and(|v| !v.is_null()) {
            return Err(ApiError::new(400, format!("{name} is not recompiled yet.")));
        }
        ini::validate_setting(&self.settings_catalog, key, value, platform::PLATFORM)?;
        let key = key.unwrap();
        let rows = ini::catalog_rows(&self.settings_catalog, platform::PLATFORM);
        let row = rows[key];
        if value.is_some_and(|v| !v.is_null()) {
            let games = row.get("games").and_then(Value::as_array);
            if games.is_some_and(|games| !games.iter().any(|g| g.as_str() == Some(game_id)))
                || !ini::supports_setting(&title, key)
            {
                return Err(ApiError::new(
                    400,
                    format!("{name} does not support setting '{key}'."),
                ));
            }
        }
        if let (Some(vs), Some(sup)) = (value.and_then(Value::as_str), ini::supported_values(&title, key)) {
            if !sup.iter().any(|v| v.as_str() == Some(vs)) {
                let label = row.get("label").and_then(Value::as_str).unwrap_or(key).to_lowercase();
                return Err(ApiError::new(400, format!("{name} does not support {label} '{vs}'.")));
            }
        }
        let mut inner = self.inner.lock().unwrap();
        if let Some(rid) = self.running_install_sibling_locked(&mut inner, game_id) {
            let rname = self.title_name(&rid);
            return Err(ApiError::new(
                409,
                format!("{rname} is running. Close it before changing settings."),
            ));
        }
        if ini::is_unified_row(row) {
            for sid in self.shared_install_ids(game_id) {
                Self::ensure_game_cfg(&mut inner.config, &sid)
                    .insert("use_unified_settings".into(), json!(false));
            }
            self.save_config(&inner.config)?;
        }
        let ini_path = self.game_settings_path(game_id);
        let mut values = ini::read_settings(&ini_path);
        match value.and_then(Value::as_str) {
            Some(s) => {
                values.insert(key.to_string(), ini::trim_ws(s).to_string());
            }
            None => {
                values.remove(key);
            }
        }
        ini::write_settings(&ini_path, &values)
            .map_err(|e| ApiError::new(500, format!("Could not write settings: {e}")))?;
        let settings = self.game_settings_object_locked(&mut inner, game_id);
        Ok(json!({ "game": game_id, "settings": settings }))
    }

    pub fn reset_game_tab(&self, body: &Value) -> Result<Value, ApiError> {
        let game_id = body.get("game").and_then(Value::as_str);
        let tab_id = body.get("tab").and_then(Value::as_str).unwrap_or("");
        let title = self.require_title(game_id)?;
        let game_id = game_id.unwrap();
        let name = title.get("name").and_then(Value::as_str).unwrap_or(game_id);
        if !title.get("release").is_some_and(|v| !v.is_null()) {
            return Err(ApiError::new(400, format!("{name} is not recompiled yet.")));
        }
        let tab = self
            .settings_catalog
            .get("tabs")
            .and_then(Value::as_array)
            .and_then(|tabs| tabs.iter().find(|t| t.get("id").and_then(Value::as_str) == Some(tab_id)))
            .ok_or_else(|| ApiError::new(400, format!("There's no settings tab called '{tab_id}'.")))?;
        let mut inner = self.inner.lock().unwrap();
        if let Some(rid) = self.running_install_sibling_locked(&mut inner, game_id) {
            let rname = self.title_name(&rid);
            return Err(ApiError::new(409, format!("{rname} is running. Close it first.")));
        }
        let ini_path = self.game_settings_path(game_id);
        let mut values = ini::read_settings(&ini_path);
        let mut touched_unified = false;
        if let Some(rows) = tab.get("rows").and_then(Value::as_array) {
            for row in rows {
                if row.get("screen").is_none() {
                    if let Some(k) = row.get("key").and_then(Value::as_str) {
                        let existed = values.remove(k).is_some();
                        if ini::is_unified_row(row)
                            && (existed
                                || inner
                                    .config
                                    .get("unified_settings")
                                    .and_then(|u| u.get(k))
                                    .is_some())
                        {
                            touched_unified = true;
                        }
                    }
                }
            }
        }
        if touched_unified && self.shared_use_unified_locked(&inner.config, game_id) {
            for sid in self.shared_install_ids(game_id) {
                Self::ensure_game_cfg(&mut inner.config, &sid)
                    .insert("use_unified_settings".into(), json!(false));
            }
            self.save_config(&inner.config)?;
        }
        ini::write_settings(&ini_path, &values)
            .map_err(|e| ApiError::new(500, format!("Could not write settings: {e}")))?;
        let settings = self.game_settings_object_locked(&mut inner, game_id);
        Ok(json!({ "game": game_id, "settings": settings }))
    }

    pub fn set_game_settings_mode(&self, body: &Value) -> Result<Value, ApiError> {
        let game_id = body.get("game").and_then(Value::as_str);
        let mode = body.get("mode").and_then(Value::as_str).unwrap_or("");
        self.require_title(game_id)?;
        let game_id = game_id.unwrap();
        if mode != "unified" && mode != "custom" {
            return Err(ApiError::new(400, "Mode must be 'unified' or 'custom'."));
        }
        let mut inner = self.inner.lock().unwrap();
        if let Some(rid) = self.running_install_sibling_locked(&mut inner, game_id) {
            let rname = self.title_name(&rid);
            return Err(ApiError::new(409, format!("{rname} is running. Close it first.")));
        }
        for sid in self.shared_install_ids(game_id) {
            Self::ensure_game_cfg(&mut inner.config, &sid)
                .insert("use_unified_settings".into(), json!(mode == "unified"));
        }
        self.save_config(&inner.config)?;
        if mode == "unified" {
            self.sync_game_ini_locked(&mut inner, game_id)?;
        }
        let settings = self.game_settings_object_locked(&mut inner, game_id);
        Ok(json!({ "game": game_id, "settings": settings }))
    }

    // -- GitHub release checking & downloading

    pub fn start_fullscreen(&self) -> bool {
        let inner = self.inner.lock().unwrap();
        inner
            .config
            .get("unified_settings")
            .and_then(|u| u.get("fullscreen"))
            .and_then(Value::as_str)
            .is_some_and(|v| v.eq_ignore_ascii_case("on"))
    }

    pub fn auto_check_enabled(&self) -> bool {
        let inner = self.inner.lock().unwrap();
        let val = inner
            .config
            .get("unified_settings")
            .and_then(|u| u.get("update_check"))
            .and_then(Value::as_str)
            .unwrap_or("on")
            .to_ascii_lowercase();
        matches!(val.as_str(), "on" | "1" | "true" | "yes")
    }

    pub fn maybe_auto_check_releases(self: &Arc<Self>) {
        if self.auto_check_enabled() {
            let _ = self.check_releases(&json!({}));
            self.self_update.check();
        }
    }

    pub fn check_releases(self: &Arc<Self>, body: &Value) -> Result<Value, ApiError> {
        let target_id = body.get("game").and_then(Value::as_str);
        let targets: Vec<Value> = if let Some(tid) = target_id {
            vec![self.require_title(Some(tid))?]
        } else {
            self.titles
                .iter()
                .filter(|t| t.get("release").is_some_and(|v| !v.is_null()))
                .cloned()
                .collect()
        };

        let mut started = Vec::new();
        for title in targets {
            let Some(rel) = title.get("release").and_then(Value::as_object) else {
                continue;
            };
            let tid = title.get("id").and_then(Value::as_str).unwrap_or("").to_string();
            let repo = rel.get("github").and_then(Value::as_str).unwrap_or("").to_string();
            let group = self.shared_release_ids(&tid);
            {
                let mut inner = self.inner.lock().unwrap();
                if group.iter().any(|sid| inner.downloads[sid].busy) {
                    continue;
                }
                for sid in &group {
                    let dl = inner.downloads.get_mut(sid).unwrap();
                    dl.busy = true;
                    dl.status = "checking".into();
                    dl.error = None;
                    dl.message = format!("Checking GitHub ({repo})...");
                    started.push(sid.clone());
                }
            }
            let me = Arc::clone(self);
            thread::spawn(move || me.run_release_check(&tid));
        }
        Ok(json!({ "checking": started }))
    }

    pub fn github_token() -> String {
        std::env::var("NEST_GITHUB_TOKEN")
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| std::env::var("PS2HOST_GITHUB_TOKEN").ok())
            .unwrap_or_default()
    }

    fn run_release_check(&self, game_id: &str) {
        let title = &self.titles_by_id[game_id];
        let rel_cfg = title.get("release").and_then(Value::as_object).unwrap();
        let repo = rel_cfg.get("github").and_then(Value::as_str).unwrap_or("");
        let rel_name = rel_cfg.get("name").and_then(Value::as_str).unwrap_or("");
        let url = format!("https://api.github.com/repos/{repo}/releases?per_page=20");
        let ua = format!("NEST-Launcher/{NEST_VERSION}");
        let token = Self::github_token();

        let installed_ver = {
            let inner = self.inner.lock().unwrap();
            if self.find_game_exe_with_cfg(&inner.config, game_id).is_some() {
                self.shared_installed_version(&inner.config, game_id)
            } else {
                String::new()
            }
        };

        let result: Result<releases::SelectedRelease, String> = (|| {
            let raw = releases::github_get_bytes(&url, &ua, true, 10, &token, None)?;
            let val: Value = serde_json::from_slice(&raw)
                .map_err(|e| format!("Invalid GitHub JSON: {e}"))?;
            let arr = val
                .as_array()
                .ok_or_else(|| "GitHub returned an unexpected response.".to_string())?;
            Ok(releases::select_release(
                arr,
                &installed_ver,
                rel_name,
                platform::PLATFORM,
            ))
        })();

        let group = self.shared_release_ids(game_id);
        let mut inner = self.inner.lock().unwrap();
        let has_exe = self.find_game_exe_with_cfg(&inner.config, game_id).is_some();
        for sid in &group {
            let dl = inner.downloads.get_mut(sid).unwrap();
            dl.busy = false;
            match &result {
                Err(err) => {
                    dl.status = "error".into();
                    dl.error = Some(err.clone());
                    dl.message = format!("Could not check GitHub: {err}");
                }
                Ok(picked) => {
                    dl.latest = picked.release.clone();
                    dl.error = None;
                    match &picked.release {
                        None => {
                            dl.status = if has_exe { "up_to_date" } else { "idle" }.into();
                            dl.message = "No GitHub releases published yet.".into();
                        }
                        Some(rel) if !has_exe => {
                            dl.status = "available".into();
                            dl.message = format!("v{} ready to download from GitHub.", rel.version);
                        }
                        Some(rel) if picked.update_available => {
                            dl.status = "available".into();
                            dl.message = format!("Update v{} is available on GitHub.", rel.version);
                        }
                        Some(_) => {
                            dl.status = "up_to_date".into();
                            dl.message = format!("Up to date (v{}).", picked.current_version);
                        }
                    }
                }
            }
        }
    }

    pub fn install_game(self: &Arc<Self>, body: &Value) -> Result<Value, ApiError> {
        let game_id = body.get("game").and_then(Value::as_str);
        let title = self.require_title(game_id)?;
        let game_id = game_id.unwrap().to_string();
        let name = title.get("name").and_then(Value::as_str).unwrap_or(&game_id);
        let Some(rel_cfg) = title.get("release").and_then(Value::as_object) else {
            return Err(ApiError::new(
                400,
                format!("{name} has no downloadable release yet."),
            ));
        };
        let app_name = rel_cfg.get("app_name").and_then(Value::as_str).unwrap_or(name);
        let group = self.shared_release_ids(&game_id);

        let rel_copy = {
            let mut inner = self.inner.lock().unwrap();
            if group.iter().any(|sid| inner.downloads[sid].busy) {
                return Err(ApiError::new(
                    409,
                    format!("{name} is already checking or downloading."),
                ));
            }
            if let Some(rid) = self.running_install_sibling_locked(&mut inner, &game_id) {
                let rname = self.title_name(&rid);
                return Err(ApiError::new(
                    409,
                    format!("Close {rname} before downloading or updating it."),
                ));
            }
            if platform::PLATFORM != "windows" && platform::PLATFORM != "linux" {
                return Err(ApiError::new(
                    409,
                    "Automatic download is supported on Windows and Linux x64.",
                ));
            }
            self.download_cancels[&game_id].store(false, Ordering::Relaxed);
            let latest = inner.downloads[&game_id]
                .latest
                .clone()
                .or_else(|| group.iter().find_map(|sid| inner.downloads[sid].latest.clone()));
            let status = if latest.is_some() { "downloading" } else { "checking" };
            let total = latest.as_ref().map(|r| r.size).unwrap_or(0);
            let message = match &latest {
                Some(r) => format!("Downloading {app_name} v{}...", r.version),
                None => "Fetching latest release...".into(),
            };
            for sid in &group {
                let dl = inner.downloads.get_mut(sid).unwrap();
                dl.busy = true;
                dl.status = status.into();
                dl.downloaded = 0;
                dl.total = total;
                dl.error = None;
                dl.message = message.clone();
            }
            latest
        };

        let me = Arc::clone(self);
        let gid = game_id.clone();
        thread::spawn(move || me.run_game_install(&gid, rel_copy));
        Ok(json!({ "ok": true, "game": game_id }))
    }

    pub fn run_game_install(&self, game_id: &str, rel_opt: Option<ReleaseInfo>) {
        let title = &self.titles_by_id[game_id];
        let rel_cfg = title.get("release").and_then(Value::as_object).unwrap();
        let repo = rel_cfg.get("github").and_then(Value::as_str).unwrap_or("");
        let rel_name = rel_cfg.get("name").and_then(Value::as_str).unwrap_or("");
        let ua = format!("NEST-Launcher/{NEST_VERSION}");
        let token = Self::github_token();
        let cancel = Arc::clone(&self.download_cancels[game_id]);
        let dest_dir = self.game_bin_dir(game_id);
        let group = self.shared_release_ids(game_id);

        let mut nonce = [0u8; 6];
        let _ = getrandom::getrandom(&mut nonce);
        let hex: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
        let stage_dir = self.work_dir.join(format!(".nest-dl-{game_id}-{hex}"));

        let res: Result<(), String> = (|| {
            let rel = match rel_opt {
                Some(r) => r,
                None => {
                    let url = format!("https://api.github.com/repos/{repo}/releases?per_page=20");
                    let raw = releases::github_get_bytes(
                        &url,
                        &ua,
                        true,
                        10,
                        &token,
                        Some(&cancel),
                    )?;
                    let val: Value = serde_json::from_slice(&raw)
                        .map_err(|e| format!("Invalid GitHub JSON: {e}"))?;
                    let arr = val
                        .as_array()
                        .ok_or_else(|| "GitHub returned an unexpected response.".to_string())?;
                    let picked = releases::select_release(arr, "", rel_name, platform::PLATFORM);
                    let r = picked
                        .release
                        .ok_or_else(|| "No GitHub release found.".to_string())?;
                    let mut inner = self.inner.lock().unwrap();
                    for sid in &group {
                        let dl = inner.downloads.get_mut(sid).unwrap();
                        dl.latest = Some(r.clone());
                        dl.status = "downloading".into();
                        dl.total = r.size;
                    }
                    r
                }
            };

            let dl_url_base = rel
                .download_url
                .as_deref()
                .ok_or_else(|| {
                    format!(
                        "Release v{} has no {} package.",
                        rel.version,
                        releases::package_label(platform::PLATFORM)
                    )
                })?;
            let asset_name = rel
                .asset_name
                .as_deref()
                .ok_or_else(|| "Missing asset filename.".to_string())?;

            fs::create_dir_all(&dest_dir).map_err(|e| e.to_string())?;
            fs::create_dir_all(&stage_dir).map_err(|e| e.to_string())?;
            let download_path = stage_dir.join(asset_name);
            let dl_url = if !token.is_empty() {
                rel.asset_api_url.as_deref().unwrap_or(dl_url_base)
            } else {
                dl_url_base
            };

            let mut file = File::create(&download_path).map_err(|e| e.to_string())?;
            let mut hasher = Sha256::new();
            let mut got = 0u64;
            let mut write_err: Option<String> = None;

            releases::github_get(
                dl_url,
                &ua,
                false,
                45,
                &token,
                Some(&cancel),
                |chunk, content_len| {
                    if write_err.is_some() {
                        return;
                    }
                    if let Err(e) = file.write_all(chunk) {
                        write_err = Some(e.to_string());
                        return;
                    }
                    hasher.update(chunk);
                    got += chunk.len() as u64;
                    let mut inner = self.inner.lock().unwrap();
                    let total = if content_len > 0 {
                        content_len
                    } else {
                        inner.downloads[game_id].total
                    };
                    let message = if total > 0 {
                        format!(
                            "Downloading v{}... {:.1} / {:.1} MB",
                            rel.version,
                            got as f64 / 1e6,
                            total as f64 / 1e6
                        )
                    } else {
                        format!("Downloading v{}... {:.1} MB", rel.version, got as f64 / 1e6)
                    };
                    for sid in &group {
                        let dl = inner.downloads.get_mut(sid).unwrap();
                        dl.downloaded = got;
                        if content_len > 0 {
                            dl.total = content_len;
                        }
                        dl.message = message.clone();
                    }
                },
            )?;
            if let Some(e) = write_err {
                return Err(e);
            }
            drop(file);

            if rel.size > 0 && got != rel.size {
                return Err(format!(
                    "Downloaded size mismatch ({got} of {} bytes).",
                    rel.size
                ));
            }

            {
                let mut inner = self.inner.lock().unwrap();
                for sid in &group {
                    let dl = inner.downloads.get_mut(sid).unwrap();
                    dl.status = "verifying".into();
                    dl.message = "Verifying SHA-256 checksum...".into();
                }
            }

            let actual_sha: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
            let mut expected_sha = rel.sha256.clone();
            if expected_sha.is_empty() {
                if let Some(sums_base) = rel.checksums_url.as_deref() {
                    let sums_url = if !token.is_empty() {
                        rel.checksums_api.as_deref().unwrap_or(sums_base)
                    } else {
                        sums_base
                    };
                    if let Ok(sums_raw) = releases::github_get_bytes(
                        sums_url,
                        &ua,
                        false,
                        10,
                        &token,
                        Some(&cancel),
                    ) {
                        expected_sha = releases::parse_sha256sums(
                            &String::from_utf8_lossy(&sums_raw),
                            asset_name,
                        );
                    }
                }
            }
            if !expected_sha.is_empty() && !actual_sha.eq_ignore_ascii_case(&expected_sha) {
                return Err("SHA-256 checksum mismatch. The download may be corrupted.".into());
            }

            if asset_name.to_ascii_lowercase().ends_with(".appimage") {
                {
                    let mut inner = self.inner.lock().unwrap();
                    for sid in &group {
                        let dl = inner.downloads.get_mut(sid).unwrap();
                        dl.status = "installing".into();
                        dl.message = "Installing AppImage...".into();
                    }
                }
                platform::set_executable(&download_path);
                let target_path = dest_dir.join(format!("{rel_name}-linux-x64.AppImage"));
                let tmp_path = dest_dir.join(format!("{rel_name}-linux-x64.AppImage.tmp"));
                fs::copy(&download_path, &tmp_path).map_err(|e| e.to_string())?;
                platform::set_executable(&tmp_path);
                fs::rename(&tmp_path, &target_path).map_err(|e| e.to_string())?;
            } else {
                {
                    let mut inner = self.inner.lock().unwrap();
                    for sid in &group {
                        let dl = inner.downloads.get_mut(sid).unwrap();
                        dl.status = "unpacking".into();
                        dl.message = format!("Unpacking v{}...", rel.version);
                    }
                }
                let unpacked = stage_dir.join("unpacked");
                fs::create_dir_all(&unpacked).map_err(|e| e.to_string())?;

                if asset_name.to_ascii_lowercase().ends_with(".zip") {
                    let f = File::open(&download_path).map_err(|e| e.to_string())?;
                    let mut zf = zip::ZipArchive::new(f).map_err(|e| e.to_string())?;
                    for i in 0..zf.len() {
                        let mut entry = zf.by_index(i).map_err(|e| e.to_string())?;
                        let name = entry.name().to_string();
                        if !releases::is_safe_archive_member(&name) {
                            return Err("Archive contains an unsafe path.".into());
                        }
                        let Some(rel_path) = entry.enclosed_name() else {
                            return Err("Archive contains an unsafe path.".into());
                        };
                        let out_path = unpacked.join(rel_path);
                        if entry.is_dir() {
                            fs::create_dir_all(&out_path).map_err(|e| e.to_string())?;
                        } else {
                            if let Some(parent) = out_path.parent() {
                                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                            }
                            let mut out = File::create(&out_path).map_err(|e| e.to_string())?;
                            std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
                        }
                    }
                } else {
                    let f = File::open(&download_path).map_err(|e| e.to_string())?;
                    let gz = GzDecoder::new(f);
                    let mut tf = tar::Archive::new(gz);
                    for entry in tf.entries().map_err(|e| e.to_string())? {
                        let mut entry = entry.map_err(|e| e.to_string())?;
                        let etype = entry.header().entry_type();
                        if etype.is_symlink() || etype.is_hard_link() {
                            return Err("Archive contains an unsafe path or link.".into());
                        }
                        let p = entry.path().map_err(|e| e.to_string())?.to_path_buf();
                        if !releases::is_safe_archive_member(&p.to_string_lossy()) {
                            return Err("Archive contains an unsafe path or link.".into());
                        }
                        let out_path = unpacked.join(&p);
                        if etype.is_dir() {
                            fs::create_dir_all(&out_path).map_err(|e| e.to_string())?;
                        } else if etype.is_file() {
                            if let Some(parent) = out_path.parent() {
                                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                            }
                            entry.unpack(&out_path).map_err(|e| e.to_string())?;
                        }
                    }
                }

                let mut entries = Vec::new();
                for e in fs::read_dir(&unpacked).map_err(|e| e.to_string())? {
                    if let Ok(e) = e {
                        entries.push(e.path());
                    }
                }
                let top = if entries.len() == 1 && entries[0].is_dir() {
                    entries[0].clone()
                } else {
                    unpacked.clone()
                };

                let expected_bins: Vec<String> = rel_cfg
                    .get("binaries")
                    .and_then(|b| b.get(platform::PLATFORM))
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_default();
                if !expected_bins.is_empty() && !expected_bins.iter().any(|b| top.join(b).is_file()) {
                    return Err(format!(
                        "Downloaded archive does not contain {}.",
                        expected_bins[0]
                    ));
                }

                {
                    let mut inner = self.inner.lock().unwrap();
                    for sid in &group {
                        let dl = inner.downloads.get_mut(sid).unwrap();
                        dl.status = "installing".into();
                        dl.message = format!("Installing v{}...", rel.version);
                    }
                }
                releases::install_tree_safe(&top, &dest_dir, platform::PLATFORM)
                    .map_err(|e| e.to_string())?;
                if platform::PLATFORM == "linux" {
                    for b in &expected_bins {
                        let p = dest_dir.join(b);
                        if p.is_file() {
                            platform::set_executable(&p);
                        }
                    }
                }
            }

            let mut inner = self.inner.lock().unwrap();
            let now = platform::unix_secs();
            for sid in &group {
                let gcfg = Self::ensure_game_cfg(&mut inner.config, sid);
                gcfg.insert("installed_version".into(), json!(rel.version));
                gcfg.insert("installed_tag".into(), json!(rel.tag));
                gcfg.insert("installed_asset".into(), json!(asset_name));
                gcfg.insert("installed_at".into(), json!(now));
                gcfg.remove("exe_override");
            }
            self.save_config(&inner.config).map_err(|e| e.message)?;
            let _ = self.sync_game_ini_locked(&mut inner, game_id);
            for sid in &group {
                let dl = inner.downloads.get_mut(sid).unwrap();
                dl.busy = false;
                dl.status = "up_to_date".into();
                dl.error = None;
                dl.message = format!("Installed v{}. Ready for sortie.", rel.version);
            }
            Ok(())
        })();

        if let Err(err) = res {
            let cancelled = cancel.load(Ordering::Relaxed);
            let mut inner = self.inner.lock().unwrap();
            for sid in &group {
                let dl = inner.downloads.get_mut(sid).unwrap();
                dl.busy = false;
                dl.status = if cancelled { "available" } else { "error" }.into();
                dl.error = if cancelled { None } else { Some(err.clone()) };
                dl.message = if cancelled {
                    "Download cancelled.".into()
                } else {
                    format!("Install failed: {err}")
                };
            }
        }

        let _ = fs::remove_dir_all(&stage_dir);
    }

    pub fn cancel_install(&self, body: &Value) -> Result<Value, ApiError> {
        let game_id = body.get("game").and_then(Value::as_str);
        self.require_title(game_id)?;
        let gid = game_id.unwrap();
        if let Some(flag) = self.download_cancels.get(gid) {
            flag.store(true, Ordering::Relaxed);
        }
        Ok(json!({ "ok": true }))
    }

    pub fn open_release_page(&self, body: &Value) -> Result<Value, ApiError> {
        let game_id = body.get("game").and_then(Value::as_str);
        let title = self.require_title(game_id)?;
        let gid = game_id.unwrap();
        let page_url = {
            let inner = self.inner.lock().unwrap();
            inner.downloads[gid]
                .latest
                .as_ref()
                .map(|r| r.page_url.clone())
                .filter(|s| !s.is_empty())
        };
        let url = page_url.unwrap_or_else(|| {
            title
                .get("release")
                .and_then(|r| r.get("github"))
                .and_then(Value::as_str)
                .map(|repo| format!("https://github.com/{repo}/releases"))
                .unwrap_or_default()
        });
        if !releases::is_https_url(&url) {
            return Err(ApiError::new(
                400,
                "No GitHub releases page is configured for this title.",
            ));
        }
        platform::open_url(&url);
        Ok(json!({ "ok": true, "url": url }))
    }

    // -- disc, folder scan, covers, exes

    pub fn set_disc(&self, body: &Value) -> Result<Value, ApiError> {
        let game_id = body.get("game").and_then(Value::as_str);
        let raw_path = body.get("path").and_then(Value::as_str).unwrap_or("");
        let title = self.require_title(game_id)?;
        let game_id = game_id.unwrap();
        let name = title.get("name").and_then(Value::as_str).unwrap_or(game_id);
        Self::require_disc_choice(&title)?;
        if raw_path.trim().is_empty() {
            return Err(ApiError::new(400, "Give the path of a disc image."));
        }
        if raw_path.contains(['\r', '\n', '\0']) {
            return Err(ApiError::new(400, "A path must be one line of text."));
        }
        let path = platform::expand_and_abs(raw_path);
        let path_str = path.to_string_lossy().into_owned();
        {
            let mut inner = self.inner.lock().unwrap();
            if let Some(rid) = self.running_install_sibling_locked(&mut inner, game_id) {
                let rname = self.title_name(&rid);
                let msg = if rid == game_id {
                    format!("Close {name} before changing its disc.")
                } else {
                    format!("Close {rname} before changing {name}'s disc.")
                };
                return Err(ApiError::new(409, msg));
            }
            Self::ensure_game_cfg(&mut inner.config, game_id)
                .insert("disc_path".into(), json!(path_str));
            inner.disc_cache.retain(|k, _| k.0 != game_id);
        }
        let info = self.game_disc(game_id)?;
        {
            let inner = self.inner.lock().unwrap();
            self.save_config(&inner.config)?;
            if info.status == "verified" && title.get("release").is_some_and(|v| !v.is_null()) {
                let ini_path = self.game_settings_path(game_id);
                let mut values = ini::read_settings(&ini_path);
                values.insert(Self::disc_setting_key(&title), path_str);
                let _ = ini::write_settings(&ini_path, &values);
            }
        }
        Ok(json!({ "game": game_id, "disc": info }))
    }

    fn require_disc_choice(title: &Value) -> Result<(), ApiError> {
        if title.get("own_setup").is_none() {
            return Ok(());
        }
        let app_name = title["release"]["app_name"].as_str().unwrap_or("The port");
        Err(ApiError::new(400, format!("{app_name} asks for the disc image itself, the first time you launch it.")))
    }

    pub fn browse_disc(&self, body: &Value) -> Result<Value, ApiError> {
        let game_id = body.get("game").and_then(Value::as_str);
        let title = self.require_title(game_id)?;
        Self::require_disc_choice(&title)?;
        let name = title.get("name").and_then(Value::as_str).unwrap_or("game");
        let picked = platform::pick_file(&format!("Choose your {name} disc image"), "disc");
        Ok(json!({ "path": picked }))
    }

    pub fn set_disc_folder(&self, body: &Value) -> Result<Value, ApiError> {
        let raw = body
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| ApiError::new(400, "Provide a folder path."))?;
        let path_str = if raw.trim().is_empty() {
            String::new()
        } else {
            let p = platform::expand_and_abs(raw);
            if !p.is_dir() {
                return Err(ApiError::new(400, "That folder does not exist."));
            }
            p.to_string_lossy().into_owned()
        };
        {
            let mut inner = self.inner.lock().unwrap();
            inner
                .config
                .as_object_mut()
                .unwrap()
                .insert("disc_folder".into(), json!(path_str));
            self.save_config(&inner.config)?;
        }
        let scan = if path_str.is_empty() {
            json!({ "matched": [], "scanned": 0 })
        } else {
            self.scan_disc_folder(&json!({}))?
        };
        Ok(json!({ "disc_folder": path_str, "scan": scan }))
    }

    pub fn browse_disc_folder(&self) -> Value {
        json!({ "path": platform::pick_folder("Choose your Armored Core disc folder") })
    }

    fn collect_disc_candidates(base: &Path, dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        let mut files = Vec::new();
        let mut subdirs = Vec::new();
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                subdirs.push(p);
            } else if p.is_file() {
                files.push(p);
            }
        }
        let mut cue_bins = Vec::new();
        for f in &files {
            if f.extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("cue"))
                .unwrap_or(false)
            {
                if let Ok(bin) = disc::cue_data_file(f) {
                    cue_bins.push(fs::canonicalize(&bin).unwrap_or(bin));
                }
            }
        }
        files.sort();
        for f in files {
            let ext = f
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| format!(".{}", e.to_ascii_lowercase()))
                .unwrap_or_default();
            if !disc::DISC_EXTENSIONS.contains(&ext.as_str()) {
                continue;
            }
            if ext == ".bin" {
                let canon = fs::canonicalize(&f).unwrap_or_else(|_| f.clone());
                if cue_bins.contains(&canon) {
                    continue;
                }
            }
            out.push(f);
        }
        if depth < 2 {
            subdirs.sort();
            for sd in subdirs {
                let _ = base;
                Self::collect_disc_candidates(base, &sd, depth + 1, out);
            }
        }
    }

    pub fn scan_disc_folder(&self, body: &Value) -> Result<Value, ApiError> {
        let folder_str = body
            .get("path")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| {
                self.inner
                    .lock()
                    .unwrap()
                    .config
                    .get("disc_folder")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            });
        let folder = PathBuf::from(&folder_str);
        if folder_str.is_empty() || !folder.is_dir() {
            return Err(ApiError::new(400, "Set a valid Disc Folder first."));
        }

        let mut id_map: HashMap<String, Value> = HashMap::new();
        for title in &self.titles {
            for key in ["executable", "serial"] {
                if let Some(s) = title.get(key).and_then(Value::as_str) {
                    id_map.insert(disc::normalize_disc_id(s), title.clone());
                }
            }
            if let Some(alts) = title.get("alt_executables").and_then(Value::as_array) {
                for a in alts.iter().filter_map(Value::as_str) {
                    id_map.insert(disc::normalize_disc_id(a), title.clone());
                }
            }
        }

        let mut candidates = Vec::new();
        Self::collect_disc_candidates(&folder, &folder, 0, &mut candidates);

        let mut matched_by_id: BTreeMap<String, Value> = BTreeMap::new();
        for path in &candidates {
            let Ok(insp) = disc::inspect_disc(path) else {
                continue;
            };
            let Some(boot) = insp.boot else {
                continue;
            };
            let Some(title) = id_map.get(&disc::normalize_disc_id(&boot)) else {
                continue;
            };
            let tid = title.get("id").and_then(Value::as_str).unwrap_or("");
            let name = title.get("name").and_then(Value::as_str).unwrap_or(tid);
            let main_disc = title.get("executable").and_then(Value::as_str).unwrap_or("");
            // with two regions of a game in the folder, keep the one the catalog is built around
            if boot != main_disc && matched_by_id.get(tid).is_some_and(|m| m["boot"] == main_disc) {
                continue;
            }
            {
                let mut inner = self.inner.lock().unwrap();
                if self.running_install_sibling_locked(&mut inner, tid).is_some() {
                    continue;
                }
            }
            let plat = title.get("plat").and_then(Value::as_str).unwrap_or("PS2");
            let exec = title.get("executable").and_then(Value::as_str);
            let sha = title.get("executable_sha256").and_then(Value::as_str);
            let alts: Vec<String> = title
                .get("alt_executables")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
                .unwrap_or_default();

            let checked = disc::check_disc(Some(path.as_path()), plat, exec, sha, &alts);
            if checked.status == "verified" {
                let pstr = path.to_string_lossy().into_owned();
                let mut inner = self.inner.lock().unwrap();
                Self::ensure_game_cfg(&mut inner.config, tid)
                    .insert("disc_path".into(), json!(pstr));
                inner.disc_cache.retain(|k, _| k.0 != tid);
                if let Some(k) = Self::disc_key(tid, path) {
                    inner.disc_cache.insert(k, checked.clone());
                }
                let _ = self.save_config(&inner.config);
                if title.get("release").is_some_and(|v| !v.is_null()) {
                    let ini_path = self.game_settings_path(tid);
                    let mut values = ini::read_settings(&ini_path);
                    values.insert(Self::disc_setting_key(title), pstr.clone());
                    let _ = ini::write_settings(&ini_path, &values);
                }
                matched_by_id.insert(
                    tid.to_string(),
                    json!({ "game": tid, "name": name, "boot": boot, "path": pstr }),
                );
            }
        }

        let matched: Vec<Value> = matched_by_id.into_values().collect();
        let message = format!(
            "Scanned {} image(s); verified {} title(s).",
            candidates.len(),
            matched.len()
        );
        {
            let mut inner = self.inner.lock().unwrap();
            inner.scan_status = ScanStatus {
                busy: false,
                last_found: matched.len(),
                message: message.clone(),
            };
        }
        Ok(json!({ "scanned": candidates.len(), "matched": matched, "message": message }))
    }

    pub fn set_cover(&self, body: &Value) -> Result<Value, ApiError> {
        let game_id = body.get("game").and_then(Value::as_str);
        let raw_path = body.get("path").and_then(Value::as_str).unwrap_or("");
        self.require_title(game_id)?;
        let gid = game_id.unwrap();
        if raw_path.trim().is_empty() {
            return Err(ApiError::new(400, "Provide an image path."));
        }
        let path = platform::expand_and_abs(raw_path);
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| format!(".{}", e.to_ascii_lowercase()))
            .unwrap_or_default();
        if !COVER_EXTS.contains(&ext.as_str()) || !path.is_file() {
            return Err(ApiError::new(
                400,
                "Choose a valid PNG, JPG, or WEBP image file.",
            ));
        }
        let mut inner = self.inner.lock().unwrap();
        Self::ensure_game_cfg(&mut inner.config, gid)
            .insert("cover_path".into(), json!(path.to_string_lossy()));
        self.save_config(&inner.config)?;
        Ok(json!({
            "ok": true,
            "game": gid,
            "cover_url": format!("/api/cover/{gid}?t={}", platform::unix_secs_u64()),
        }))
    }

    pub fn reset_cover(&self, body: &Value) -> Result<Value, ApiError> {
        let game_id = body.get("game").and_then(Value::as_str);
        self.require_title(game_id)?;
        let gid = game_id.unwrap();
        let mut inner = self.inner.lock().unwrap();
        Self::ensure_game_cfg(&mut inner.config, gid).remove("cover_path");
        self.save_config(&inner.config)?;
        Ok(json!({ "ok": true, "game": gid }))
    }

    pub fn browse_cover(&self, body: &Value) -> Result<Value, ApiError> {
        let game_id = body.get("game").and_then(Value::as_str);
        let title = self.require_title(game_id)?;
        let name = title.get("name").and_then(Value::as_str).unwrap_or("game");
        Ok(json!({ "path": platform::pick_file(&format!("Choose box art for {name}"), "cover") }))
    }

    pub fn set_exe(&self, body: &Value) -> Result<Value, ApiError> {
        let game_id = body.get("game").and_then(Value::as_str);
        let title = self.require_title(game_id)?;
        let gid = game_id.unwrap();
        let name = title.get("name").and_then(Value::as_str).unwrap_or(gid);
        if !title.get("release").is_some_and(|v| !v.is_null()) {
            return Err(ApiError::new(400, format!("{name} is not recompiled yet.")));
        }
        let mut inner = self.inner.lock().unwrap();
        let shared_ids = self.shared_install_ids(gid);
        match body.get("path").and_then(Value::as_str).map(str::trim) {
            None | Some("") => {
                for sid in &shared_ids {
                    Self::ensure_game_cfg(&mut inner.config, sid).remove("exe_override");
                }
            }
            Some(p) => {
                let resolved = platform::expand_and_abs(p);
                if !resolved.is_file() {
                    return Err(ApiError::new(400, "There is no executable at that path."));
                }
                let s = resolved.to_string_lossy().into_owned();
                for sid in &shared_ids {
                    Self::ensure_game_cfg(&mut inner.config, sid)
                        .insert("exe_override".into(), json!(s));
                }
            }
        }
        self.save_config(&inner.config)?;
        let exe = self
            .find_game_exe_with_cfg(&inner.config, gid)
            .map(|p| p.to_string_lossy().into_owned());
        Ok(json!({ "ok": true, "exe": exe }))
    }

    pub fn browse_exe(&self, body: &Value) -> Result<Value, ApiError> {
        let game_id = body.get("game").and_then(Value::as_str);
        let title = self.require_title(game_id)?;
        let name = title.get("name").and_then(Value::as_str).unwrap_or("game");
        Ok(json!({ "path": platform::pick_file(&format!("Locate {name} executable"), "exe") }))
    }

    // -- direct game launch

    pub fn play_game(&self, body: &Value) -> Result<Value, ApiError> {
        let game_id = body.get("game").and_then(Value::as_str);
        let title = self.require_title(game_id)?;
        let gid = game_id.unwrap();
        let name = title.get("name").and_then(Value::as_str).unwrap_or(gid);
        let Some(rel_cfg) = title.get("release").and_then(Value::as_object) else {
            return Err(ApiError::new(409, format!("{name} is not yet recompiled.")));
        };
        let app_name = rel_cfg.get("app_name").and_then(Value::as_str).unwrap_or(name);

        let exe = {
            let mut inner = self.inner.lock().unwrap();
            if let Some(rid) = self.running_install_sibling_locked(&mut inner, gid) {
                let rname = self.title_name(&rid);
                let msg = if rid == gid {
                    format!("{name} is already running.")
                } else {
                    format!("{rname} is already running. Close it before launching {name}.")
                };
                return Err(ApiError::new(409, msg));
            }
            if self
                .shared_install_ids(gid)
                .iter()
                .any(|sid| inner.downloads[sid].busy)
            {
                return Err(ApiError::new(
                    409,
                    format!("{name} is currently downloading or updating."),
                ));
            }
            self.find_game_exe_with_cfg(&inner.config, gid)
                .ok_or_else(|| ApiError::new(409, format!("Download {app_name} first.")))?
        };

        let disc_info = self.game_disc(gid)?;
        let first_run = disc_info.status == "first_run";
        if disc_info.status != "verified" && !first_run {
            return Err(ApiError::new(409, "Choose a verified disc image first."));
        }
        let disc_path = disc_info.path.unwrap_or_default();

        let data_dir = self.game_data_dir(gid);
        fs::create_dir_all(&data_dir).map_err(|e| ApiError::new(500, e.to_string()))?;

        let mut inner = self.inner.lock().unwrap();
        let _ = self.sync_game_ini_locked(&mut inner, gid);
        let ini_path = self.game_settings_path(gid);
        let mut values = ini::read_settings(&ini_path);
        let disc_key = Self::disc_setting_key(&title);
        if title.get("own_setup").is_none()
            && (values.get(&disc_key).map(String::as_str) != Some(disc_path.as_str())
                || values.get("update_check").map(String::as_str) != Some("off"))
        {
            values.insert(disc_key, disc_path.clone());
            values.insert("update_check".into(), "off".into());
            ini::write_settings(&ini_path, &values)
                .map_err(|e| ApiError::new(500, e.to_string()))?;
        }

        let cwd = exe.parent().unwrap_or_else(|| Path::new("."));
        let args = if first_run {
            // without arguments the port opens its own launcher, which does the setup
            Vec::new()
        } else if let Some(custom) = title.get("launch_args").and_then(Value::as_array) {
            custom
                .iter()
                .filter_map(Value::as_str)
                .map(|arg| match arg {
                    "{disc}" => disc_path.clone(),
                    "{data}" => data_dir.to_string_lossy().into_owned(),
                    _ => arg.to_string(),
                })
                .collect()
        } else if let Some(lt) = title.get("launch_title").and_then(Value::as_str) {
            vec![
                "--no-launcher".to_string(),
                "--title".to_string(),
                lt.to_string(),
                "--disc".to_string(),
                disc_path,
                "--data".to_string(),
                data_dir.to_string_lossy().into_owned(),
            ]
        } else {
            vec![
                "--no-launcher".to_string(),
                "--game".to_string(),
                disc_path,
                "--data".to_string(),
                data_dir.to_string_lossy().into_owned(),
            ]
        };
        let child = platform::spawn_detached(&exe, &args, cwd)
            .map_err(|e| ApiError::new(500, format!("Could not launch {name}: {e}")))?;
        let pid = child.id();
        platform::write_pid(&self.game_pid_path(gid), Some(pid));
        inner.game_procs.insert(gid.to_string(), child);
        Ok(json!({ "ok": true, "game": gid, "pid": pid, "closing": true }))
    }

    // -- folder & cache utilities

    pub fn open_game_path(&self, body: &Value) -> Result<Value, ApiError> {
        let game_id = body.get("game").and_then(Value::as_str);
        let what = body.get("what").and_then(Value::as_str).unwrap_or("");
        let title = self.require_title(game_id)?;
        let gid = game_id.unwrap();
        let own_dir = self.own_setup(&self.inner.lock().unwrap().config, gid).map(|(dir, _)| dir);
        let saves = if own_dir.is_some() { "save" } else { "memcard" };
        let data_dir = own_dir.unwrap_or_else(|| self.game_data_dir(gid));
        let path = match what {
            "data" => {
                let _ = fs::create_dir_all(&data_dir);
                data_dir
            }
            "saves" => {
                let p = data_dir.join(saves);
                let _ = fs::create_dir_all(&p);
                p
            }
            "texture_pack" => {
                let inner = self.inner.lock().unwrap();
                let vals = ini::read_settings(&self.game_settings_path(gid));
                let p = self.game_texture_dir(&inner.config, gid, &vals);
                let _ = fs::create_dir_all(&p);
                p
            }
            "bin" => {
                let p = self.game_bin_dir(gid);
                let _ = fs::create_dir_all(&p);
                p
            }
            "log" => {
                let target = title.get("target").and_then(Value::as_str).unwrap_or(gid);
                let p = data_dir.join(format!("{target}.log"));
                if !p.exists() {
                    return Err(ApiError::new(404, "There's no game log there yet."));
                }
                p
            }
            _ => {
                return Err(ApiError::new(
                    400,
                    "Can open data, saves, texture_pack, bin, or log.",
                ));
            }
        };
        let s = path.to_string_lossy().into_owned();
        platform::open_with_os(&s);
        Ok(json!({ "ok": true, "path": s }))
    }

    pub fn clear_shader_cache(&self, body: &Value) -> Result<Value, ApiError> {
        let game_id = body.get("game").and_then(Value::as_str);
        let title = self.require_title(game_id)?;
        let gid = game_id.unwrap();
        let name = title.get("name").and_then(Value::as_str).unwrap_or(gid);
        let mut inner = self.inner.lock().unwrap();
        if let Some(rid) = self.running_install_sibling_locked(&mut inner, gid) {
            let rname = self.title_name(&rid);
            let msg = if rid == gid {
                format!("Close {name} before clearing its shader cache.")
            } else {
                format!("Close {rname} before clearing {name}'s shader cache.")
            };
            return Err(ApiError::new(409, msg));
        }
        let cache_dir = self.game_data_dir(gid).join("cache");
        if cache_dir.is_dir() {
            let _ = fs::remove_dir_all(&cache_dir);
        }
        Ok(json!({ "ok": true }))
    }

    // -- full UI state snapshot

    pub fn title_state(self: &Arc<Self>, title: &Value) -> Value {
        let tid = title.get("id").and_then(Value::as_str).unwrap_or("");
        let disc_info = self.disc_for(tid, Some(self)).unwrap();
        let cover_file = self.find_cover_file(tid);
        let cover_url = if let Some(ref p) = cover_file {
            Some(format!("/api/cover/{tid}?t={}", platform::file_mtime_secs(p)))
        } else if assets::bundled_cover(tid).is_some() {
            Some(format!("/api/cover/{tid}?t=0"))
        } else {
            None
        };
        let music_file = self.find_music_file(tid);
        let music_url = if let Some(ref p) = music_file {
            Some(format!("/api/music/{tid}?t={}", platform::file_mtime_secs(p)))
        } else if assets::bundled_music(tid).is_some() {
            Some(format!("/api/music/{tid}?t=0"))
        } else {
            None
        };

        let has_release = title.get("release").is_some_and(|v| !v.is_null());
        let shared_ids = self.shared_install_ids(tid);
        let (exe, installed, running, install_running, exe_override, play_seconds, has_custom_cover, settings, tex_dir, dl) = {
            let mut inner = self.inner.lock().unwrap();
            let exe = self.find_game_exe_with_cfg(&inner.config, tid);
            let installed = exe.is_some();
            let running = self.is_game_running_locked(&mut inner, tid);
            let install_running = self.running_install_sibling_locked(&mut inner, tid).is_some();
            let gcfg = Self::get_game_cfg(&inner.config, tid);
            let exe_override = shared_ids.iter().any(|sid| {
                Self::get_game_cfg(&inner.config, sid)
                    .and_then(|g| g.get("exe_override"))
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
            });
            let play_seconds = gcfg
                .and_then(|g| g.get("play_seconds"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let has_custom_cover = gcfg
                .and_then(|g| g.get("cover_path"))
                .and_then(Value::as_str)
                .is_some_and(|s| Path::new(s).is_file());
            let settings = if has_release {
                Some(self.game_settings_object_locked(&mut inner, tid))
            } else {
                None
            };
            let tex_dir = if has_release {
                let vals = ini::read_settings(&self.game_settings_path(tid));
                Some(self.game_texture_dir(&inner.config, tid, &vals))
            } else {
                None
            };
            let dl = inner.downloads[tid].clone();
            (
                exe,
                installed,
                running,
                install_running,
                exe_override,
                play_seconds,
                has_custom_cover,
                settings,
                tex_dir,
                dl,
            )
        };

        let installed_ver = {
            let inner = self.inner.lock().unwrap();
            if installed {
                self.shared_installed_version(&inner.config, tid)
            } else {
                String::new()
            }
        };

        let latest = dl.latest.as_ref();
        let update_available = installed
            && latest.is_some_and(|l| {
                !l.version.is_empty()
                    && (installed_ver.is_empty()
                        || releases::compare_versions(&l.version, &installed_ver) > 0)
            });

        let tex_pack = tex_dir.map(|d| {
            let files = self.texture_files(tid, &d);
            json!({
                "dir": d.to_string_lossy(),
                "exists": d.is_dir(),
                "files": files,
            })
        });

        let ready = has_release && installed && matches!(disc_info.status.as_str(), "verified" | "first_run") && !dl.busy && !install_running;
        let release_url = latest
            .map(|l| l.page_url.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                title
                    .get("release")
                    .and_then(|r| r.get("github"))
                    .and_then(Value::as_str)
                    .map(|repo| format!("https://github.com/{repo}/releases"))
                    .unwrap_or_default()
            });

        let mut obj = title.as_object().cloned().unwrap_or_default();
        obj.insert("installed".into(), json!(installed));
        obj.insert(
            "exe".into(),
            match exe {
                Some(p) => json!(p.to_string_lossy()),
                None => Value::Null,
            },
        );
        obj.insert("installed_version".into(), json!(installed_ver));
        obj.insert("exe_override".into(), json!(exe_override));
        obj.insert("running".into(), json!(running));
        obj.insert("ready".into(), json!(ready));
        obj.insert("play_seconds".into(), json!(play_seconds));
        obj.insert("disc".into(), serde_json::to_value(&disc_info).unwrap());
        obj.insert("cover_url".into(), json!(cover_url));
        obj.insert("has_custom_cover".into(), json!(has_custom_cover));
        obj.insert("music_url".into(), json!(music_url));
        obj.insert("settings".into(), settings.unwrap_or(Value::Null));
        obj.insert("texture_pack".into(), tex_pack.unwrap_or(Value::Null));
        obj.insert(
            "download".into(),
            json!({
                "status": dl.status,
                "busy": dl.busy,
                "downloaded": dl.downloaded,
                "total": dl.total,
                "message": dl.message,
                "error": dl.error,
                "update_available": update_available,
                "latest_version": latest.map(|l| l.version.as_str()),
                "latest_tag": latest.map(|l| l.tag.as_str()),
                "latest_notes": latest.map(|l| l.notes.clone()).unwrap_or_default(),
                "asset_name": latest.and_then(|l| l.asset_name.as_deref()),
                "asset_size": latest.map(|l| l.size).unwrap_or(0),
                "release_url": release_url,
                "package_label": releases::package_label(platform::PLATFORM),
            }),
        );
        Value::Object(obj)
    }

    pub fn state(self: &Arc<Self>) -> Value {
        let titles_out: Vec<Value> = self.titles.iter().map(|t| self.title_state(t)).collect();
        let discs_verified = titles_out
            .iter()
            .filter(|t| t.get("disc").and_then(|d| d.get("status")).and_then(Value::as_str) == Some("verified"))
            .count();
        let playable_count = titles_out
            .iter()
            .filter(|t| t.get("status").and_then(Value::as_str) == Some("playable"))
            .count();
        let installed_count = titles_out
            .iter()
            .filter(|t| t.get("installed").and_then(Value::as_bool).unwrap_or(false))
            .count();

        let inner = self.inner.lock().unwrap();
        let disc_folder = inner
            .config
            .get("disc_folder")
            .and_then(Value::as_str)
            .unwrap_or("");
        let unified_settings = inner
            .config
            .get("unified_settings")
            .cloned()
            .unwrap_or_else(|| json!({}));

        json!({
            "version": NEST_VERSION,
            "nest_update": self.self_update.state_json(),
            "platform": platform::PLATFORM,
            "data_dir": self.data_dir.to_string_lossy(),
            "disc_folder": disc_folder,
            "scan": {
                "busy": inner.scan_status.busy,
                "last_found": inner.scan_status.last_found,
                "message": inner.scan_status.message,
            },
            "eras": self.eras,
            "titles": titles_out,
            "catalog": self.settings_catalog,
            "unified_settings": unified_settings,
            "summary": {
                "total_titles": titles_out.len(),
                "playable": playable_count,
                "installed": installed_count,
                "discs_verified": discs_verified,
            },
        })
    }
}
