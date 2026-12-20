//! Native NEST window (egui/eframe). Replaces the old browser UI: same screens, same backend
//! routes (called in-process through `crate::api`), no HTTP server and no browser.

pub mod audio;
pub mod chrome;
pub mod draw;
pub mod input;
pub mod screens;
pub mod textures;
pub mod theme;

use crate::{api, assets};
use crate::launcher::NestLauncher;
use audio::{Audio, Sfx};
use eframe::egui::{self, Pos2, Rect, Vec2};
use input::{Input, Nav};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use textures::Textures;

pub struct Options {
    pub title_screen: bool,
    pub fullscreen: bool,
}

#[derive(Default, Clone, Copy)]
pub struct Outcome {
    /// The user asked to restart into a freshly installed NEST update.
    pub restart: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Screen {
    Title,
    Coll,
    Mis,
    Mods,
    Settings,
}

/// The 1600x900-based stage the old UI laid out on, stretched for 16:10 and ultrawide
/// exactly like its `fit()`: `rect` is the stage in egui points, the rest are its CSS vars.
#[derive(Clone, Copy, Debug)]
pub struct Stage {
    pub rect: Rect,
    pub w: f32,
    pub h: f32,
    pub pad_x: f32,
    pub list_w: f32,
    pub info_w: f32,
    pub hero_left: f32,
    pub hero_right: f32,
    pub info_top: f32,
    pub extra_h: f32,
}

impl Stage {
    /// `vw`, `vh`: window size in unzoomed points. Returns the stage and the zoom to apply.
    fn fit(vw: f32, vh: f32) -> (f32, f32, f32) {
        let (vw, vh) = (vw.max(320.0), vh.max(240.0));
        if vw / vh >= 16.0 / 9.0 {
            let k = vh / 900.0;
            (((vw / k).round()).clamp(1600.0, 3600.0), 900.0, k)
        } else {
            let k = vw / 1600.0;
            (1600.0, ((vh / k).round()).clamp(900.0, 1300.0), k)
        }
    }

    fn new(screen: Rect, w: f32, h: f32) -> Self {
        let extra_w = (w - 1600.0).max(0.0);
        let extra_h = (h - 900.0).max(0.0);
        let pad_x = if w <= 2200.0 { (48.0 + (extra_w * 0.03).min(20.0)).round() } else { (68.0 + (w - 2200.0) * 0.36).round() };
        let list_w = (560.0 + (extra_w * 0.08).min(60.0)).round();
        let info_w = (362.0 + (extra_w * 0.11).min(78.0)).round();
        let rect = Rect::from_center_size(screen.center(), Vec2::new(w, h));
        Self {
            rect,
            w,
            h,
            pad_x,
            list_w,
            info_w,
            hero_left: pad_x + list_w + 46.0,
            hero_right: pad_x + (info_w - 140.0).max(222.0),
            info_top: (186.0 + extra_h * 0.32).round(),
            extra_h,
        }
    }

    /// Stage-local CSS coordinates → screen position.
    pub fn at(&self, x: f32, y: f32) -> Pos2 {
        self.rect.min + Vec2::new(x, y)
    }

    /// Stage-local rect (`left, top, width, height` like CSS absolute positioning).
    pub fn r(&self, x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(self.at(x, y), Vec2::new(w, h))
    }
}

pub struct Toast {
    pub msg: String,
    pub bad: bool,
    pub shown: Instant,
    pub until: Instant,
}

type Callback = Box<dyn FnOnce(&mut NestApp, Result<Value, String>)>;

pub struct NestApp {
    pub l: Arc<NestLauncher>,
    pub ctx: egui::Context,
    /// Latest launcher state (the old `GET /api/state`).
    pub s: Value,
    pub screen: Screen,
    pub sel_idx: usize,
    pub set_scope: String,
    pub set_tab: usize,
    pub set_row: usize,
    pub binding_key: Option<String>,
    pub disc_modal: bool,
    /// Controller focus in the top bar (see `chrome::top_items`).
    pub top_focus: Option<usize>,
    pub input: Input,
    pub audio: Audio,
    pub tex: Textures,
    pub toast: Option<Toast>,
    pub st: screens::States,
    pub fullscreen: bool,
    pub screen_changed: Instant,
    last_refresh: Instant,
    /// Bumped by every synchronous refresh; a background refresh started earlier is dropped.
    state_gen: u64,
    bg_state: Option<Receiver<(u64, Value)>>,
    jobs: HashMap<u64, Callback>,
    job_tx: Sender<(u64, Result<Value, String>)>,
    job_rx: Receiver<(u64, Result<Value, String>)>,
    next_job: u64,
    close_at: Option<Instant>,
    outcome: Arc<Mutex<Outcome>>,
    last_upd_status: String,
    ui_prefs: PathBuf,
    snapshot: Option<snapshot::Plan>,
}

impl NestApp {
    fn new(cc: &eframe::CreationContext, l: Arc<NestLauncher>, opts: &Options, outcome: Arc<Mutex<Outcome>>) -> Self {
        theme::install_fonts(&cc.egui_ctx);
        cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
        let s = l.state();
        let ui_prefs = l.data_dir.join("ui.json");
        let prefs: Value = std::fs::read(&ui_prefs).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(json!({}));
        let mut audio = Audio::new();
        audio.muted = prefs.get("bgm_muted").and_then(Value::as_bool).unwrap_or(false);
        let (job_tx, job_rx) = channel();
        let sel_idx = s["titles"].as_array().and_then(|t| t.iter().position(|t| t["id"] == "ac2")).unwrap_or(0);
        let mut app = Self {
            l,
            ctx: cc.egui_ctx.clone(),
            s,
            screen: if opts.title_screen { Screen::Title } else { Screen::Coll },
            sel_idx,
            set_scope: "unified".into(),
            set_tab: 0,
            set_row: 0,
            binding_key: None,
            disc_modal: false,
            top_focus: None,
            input: Input::new(),
            audio,
            tex: Textures::new(),
            toast: None,
            st: screens::States::default(),
            fullscreen: opts.fullscreen,
            screen_changed: Instant::now(),
            last_refresh: Instant::now(),
            state_gen: 0,
            bg_state: None,
            jobs: HashMap::new(),
            job_tx,
            job_rx,
            next_job: 0,
            close_at: None,
            outcome,
            last_upd_status: String::new(),
            ui_prefs,
            snapshot: snapshot::Plan::from_env(),
        };
        if let Some(plan) = app.snapshot.take() {
            plan.apply(&mut app);
            app.snapshot = Some(plan);
        }
        app
    }

    // ------------------------------------------------------------------ state

    pub fn titles(&self) -> &[Value] {
        self.s["titles"].as_array().map(Vec::as_slice).unwrap_or(&[])
    }

    /// The selected title (`S.titles[selIdx]`).
    pub fn cur(&self) -> &Value {
        static NULL: Value = Value::Null;
        self.titles().get(self.sel_idx).unwrap_or(&NULL)
    }

    pub fn title_by_id(&self, id: &str) -> Option<&Value> {
        self.titles().iter().find(|t| t["id"] == id)
    }

    pub fn refresh(&mut self) {
        self.state_gen += 1;
        self.set_state(self.l.state());
    }

    fn set_state(&mut self, s: Value) {
        self.s = s;
        self.last_refresh = Instant::now();
        let n = self.titles().len();
        if n > 0 && self.sel_idx >= n {
            self.sel_idx = n - 1;
        }
    }

    fn busy(&self) -> bool {
        self.titles().iter().any(|t| t["download"]["busy"] == true || t["running"] == true)
            || self.s["nest_update"]["busy"] == true
            || self.s["scan"]["busy"] == true
            || self.titles().iter().any(|t| t["disc"]["status"] == "checking")
    }

    // ------------------------------------------------------------------ backend calls

    /// Call a launcher route (the old `post()`): refreshes state on success; on failure plays
    /// the denied sound, shows the error as a toast and returns `None`.
    pub fn api(&mut self, path: &str, body: Value) -> Option<Value> {
        match api::dispatch(&self.l, path, &body) {
            Ok(v) => {
                self.refresh();
                Some(v)
            }
            Err(e) => {
                self.sfx(Sfx::Denied);
                self.toast(&e.message, true);
                None
            }
        }
    }

    /// Like `api`, but runs on a background thread so slow routes (file pickers, disc
    /// hashing, folder scans) don't freeze the window. `then` runs on the UI thread with the
    /// result after state has been refreshed; errors are already toasted.
    pub fn api_bg(&mut self, path: &str, body: Value, then: impl FnOnce(&mut NestApp, Value) + 'static) {
        let id = self.next_job;
        self.next_job += 1;
        self.jobs.insert(
            id,
            Box::new(move |app: &mut NestApp, res: Result<Value, String>| match res {
                Ok(v) => then(app, v),
                Err(msg) => {
                    app.sfx(Sfx::Denied);
                    app.toast(&msg, true);
                }
            }),
        );
        let (l, tx, path) = (Arc::clone(&self.l), self.job_tx.clone(), path.to_string());
        thread::spawn(move || {
            let res = api::dispatch(&l, &path, &body).map_err(|e| e.message);
            let _ = tx.send((id, res));
        });
    }

    fn drain_jobs(&mut self) {
        while let Ok((id, res)) = self.job_rx.try_recv() {
            self.refresh();
            if let Some(cb) = self.jobs.remove(&id) {
                cb(self, res);
            }
        }
    }

    // ------------------------------------------------------------------ feedback

    pub fn toast(&mut self, msg: &str, bad: bool) {
        self.toast_for(msg, bad, 4500);
    }

    pub fn toast_for(&mut self, msg: &str, bad: bool, ms: u64) {
        let now = Instant::now();
        let shown = match &self.toast {
            Some(t) if now < t.until => t.shown,
            _ => now,
        };
        self.toast = Some(Toast { msg: msg.to_string(), bad, shown, until: now + Duration::from_millis(ms) });
    }

    pub fn sfx(&mut self, s: Sfx) {
        self.audio.play(s);
    }

    // ------------------------------------------------------------------ navigation

    /// The old `goScreen`.
    pub fn go(&mut self, next: Screen) {
        if next != self.screen {
            self.sfx(if next == Screen::Coll && self.screen != Screen::Title { Sfx::Back } else { Sfx::Confirm });
            self.screen_changed = Instant::now();
        }
        self.screen = next;
        self.binding_key = None;
        self.top_focus = None;
        self.st.coll.action_focus = None;
    }

    /// The old `handleNav`.
    pub fn nav(&mut self, a: Nav) {
        if screens::boot::active(self) {
            screens::boot::skip(self);
            return;
        }
        if self.disc_modal {
            screens::discs::nav(self, a);
            return;
        }
        if self.screen == Screen::Title {
            if matches!(a, Nav::Select | Nav::Back) {
                self.go(Screen::Coll);
            }
            return;
        }
        if let Some(f) = self.top_focus {
            let n = chrome::top_items(self).len();
            match a {
                Nav::Left | Nav::Right if n > 0 => {
                    self.top_focus = Some((f + if a == Nav::Right { 1 } else { n - 1 }) % n);
                    self.sfx(Sfx::Move);
                }
                Nav::Select => {
                    self.top_focus = None;
                    if let Some(item) = chrome::top_items(self).get(f).copied() {
                        chrome::activate(self, item);
                    }
                }
                Nav::Back | Nav::Menu | Nav::Down => {
                    self.top_focus = None;
                    self.sfx(Sfx::Back);
                }
                _ => {}
            }
            return;
        }
        if a == Nav::Menu {
            chrome::open_top_menu(self);
            return;
        }
        match self.screen {
            Screen::Title => {}
            Screen::Coll => screens::collection::nav(self, a),
            Screen::Mis => screens::briefing::nav(self, a),
            Screen::Mods => screens::mods::nav(self, a),
            Screen::Settings => screens::settings::nav(self, a),
        }
    }

    // ------------------------------------------------------------------ window actions

    /// Launch the selected game and close NEST (the old `runPrimary("play")`).
    pub fn launch(&mut self, game: &str, name: &str) {
        self.sfx(Sfx::Sortie);
        self.audio.fade_out_now();
        match api::dispatch(&self.l, "game/play", &json!({ "game": game })) {
            Ok(r) if r["ok"] == true => {
                self.toast(&format!("Launching {name}..."), false);
                self.close_at = Some(Instant::now() + Duration::from_millis(180));
            }
            Ok(_) => {}
            Err(e) => {
                self.sfx(Sfx::Denied);
                self.toast(&e.message, true);
            }
        }
    }

    /// Restart into an installed NEST update.
    pub fn restart_for_update(&mut self) {
        if self.api("nest/restart", json!({})).is_some() {
            self.outcome.lock().unwrap().restart = true;
            self.toast_for("Restarting NEST...", false, 8000);
            self.close_at = Some(Instant::now() + Duration::from_millis(120));
        }
    }

    pub fn set_fullscreen(&mut self, on: bool) {
        self.fullscreen = on;
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
    }

    pub fn toggle_mute(&mut self) {
        self.audio.muted = !self.audio.muted;
        let _ = std::fs::write(&self.ui_prefs, json!({ "bgm_muted": self.audio.muted }).to_string());
        self.sfx(Sfx::Step);
        let msg = if self.audio.muted { "Preview music muted." } else { "Preview music enabled." };
        self.toast_for(msg, false, 2000);
    }

    /// Prompt glyph style for hints.
    pub fn prompt_mode(&self) -> draw::PromptMode {
        let pref = self.s["unified_settings"]["button_prompts"].as_str().unwrap_or("auto");
        self.input.prompt_mode(pref)
    }

    // ------------------------------------------------------------------ frame

    fn sync_audio(&mut self) {
        let vol = &self.s["unified_settings"]["master_volume"];
        self.audio.master_volume = vol.as_f64().or_else(|| vol.as_str().and_then(|v| v.parse().ok())).unwrap_or(50.0) as f32;
        self.audio.ducked = matches!(self.screen, Screen::Settings | Screen::Mods);
        let any_running = self.titles().iter().any(|t| t["running"] == true);
        let want = if screens::boot::active(self) || any_running || self.screen == Screen::Title || self.close_at.is_some() {
            None
        } else {
            self.cur()["music_url"].as_str().map(String::from)
        };
        self.audio.want_music(want.as_deref());
        let (l, titles) = (Arc::clone(&self.l), self.titles().to_vec());
        self.audio.tick(|url| {
            // The user's file first, then the bundled track in case theirs won't decode.
            let Some(gid) = titles.iter().find(|t| t["music_url"] == url).and_then(|t| t["id"].as_str()) else {
                return Vec::new();
            };
            let user = l.find_music_file(gid).and_then(|p| std::fs::read(p).ok());
            user.into_iter().chain(assets::bundled_music(gid).map(|(b, _)| b.to_vec())).collect()
        });
    }

    fn update_toasts_for_self_update(&mut self) {
        let u = &self.s["nest_update"];
        let status = u["status"].as_str().unwrap_or("").to_string();
        if status != self.last_upd_status {
            let msg = u["message"].as_str().unwrap_or("").to_string();
            if status == "error" && !self.last_upd_status.is_empty() && self.last_upd_status != "checking" {
                self.toast_for(&msg, true, 7000);
            }
            if status == "ready" {
                self.toast_for(&msg, false, 7000);
            }
            self.last_upd_status = status;
        }
    }
}

impl eframe::App for NestApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.drain_jobs();
        let every = if self.busy() { Duration::from_millis(500) } else { Duration::from_millis(1500) };
        // Periodic refreshes run off the UI thread (state() stats files and folders); paused
        // while minimized unless something is in progress.
        let minimized = ctx.input(|i| i.viewport().minimized == Some(true));
        if let Some(rx) = &self.bg_state {
            match rx.try_recv() {
                Ok((gen, s)) => {
                    self.bg_state = None;
                    if gen == self.state_gen {
                        self.set_state(s);
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.bg_state = None,
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        } else if self.last_refresh.elapsed() >= every && (!minimized || self.busy()) {
            let (tx, rx) = channel();
            let (l, gen, c2) = (Arc::clone(&self.l), self.state_gen, ctx.clone());
            thread::spawn(move || {
                let _ = tx.send((gen, l.state()));
                c2.request_repaint();
            });
            self.bg_state = Some(rx);
        }
        self.update_toasts_for_self_update();

        // Pointer use switches prompts back to mouse/keyboard style, like the old click handler.
        if ctx.input(|i| i.pointer.any_pressed()) {
            self.input.kind = input::InputKind::Keyboard;
            // Clicking anywhere leaves the controller top-menu and collection action focus.
            self.top_focus = None;
            self.st.coll.action_focus = None;
            if screens::boot::active(self) {
                screens::boot::skip(self);
            }
        }
        let capture = self.binding_key.is_some();
        for a in self.input.poll(&ctx, capture) {
            self.nav(a);
        }
        if capture {
            screens::settings::capture_binding(self, &ctx);
        }
        self.sync_audio();

        // Scale the stage like the old fit(): zoom so the stage fills the window.
        let zoom = ctx.zoom_factor();
        let win = ctx.content_rect();
        let (w, h, k) = Stage::fit(win.width() * zoom, win.height() * zoom);
        if (k - zoom).abs() > 0.001 {
            ctx.set_zoom_factor(k);
        }
        let stage = Stage::new(ctx.content_rect(), w, h);

        let painter = ui.painter().clone();
        painter.rect_filled(ctx.content_rect(), 0.0, theme::PAGE);
        let mut stage_ui = ui.new_child(egui::UiBuilder::new().max_rect(stage.rect));
        stage_ui.set_clip_rect(stage.rect);
        screens::show(self, &mut stage_ui, &stage);
        if self.disc_modal {
            screens::discs::show(self, &mut stage_ui, &stage);
        }
        chrome::toast(self, &stage_ui, &stage);
        if screens::boot::visible(self) {
            screens::boot::show(self, &mut stage_ui, &stage);
        }

        if let Some(at) = self.close_at {
            if Instant::now() >= at {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint();
        }
        if let Some(mut plan) = self.snapshot.take() {
            plan.frame(&ctx, self.tex.busy());
            self.snapshot = Some(plan);
        }
        let animating = self.audio.is_animating()
            || self.toast.as_ref().is_some_and(|t| t.until + Duration::from_millis(300) > Instant::now())
            || self.screen_changed.elapsed() < Duration::from_millis(400)
            || self.input.any_held();
        // Pads aren't window events, so poll them while focused; idle otherwise.
        let pad_poll = self.input.has_gamepad() && ctx.input(|i| i.focused);
        ctx.request_repaint_after(Duration::from_millis(if animating {
            16
        } else if pad_poll {
            50
        } else {
            500
        }));
    }
}

/// Open the NEST window and run until it closes.
pub fn run(l: Arc<NestLauncher>, opts: Options) -> Result<Outcome, String> {
    let (mut w, mut h) = crate::platform::initial_window_size(None);
    // Snapshots render at a fixed size (default 1280x720, the stage at 0.8x; Xvfb caps windows at 1280 wide) so they compare with references.
    if std::env::var_os("NEST_SNAPSHOT").is_some() {
        let spec = std::env::var("NEST_SNAPSHOT_STATE").unwrap_or_default();
        let size = spec.split(';').find_map(|kv| kv.trim().strip_prefix("size=").map(String::from));
        (w, h) = size.as_deref().and_then(|s| s.split_once('x')).and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?))).unwrap_or((1280, 720));
    }
    let icon = eframe::icon_data::from_png_bytes(crate::assets::ICON_PNG).ok();
    let mut vp = egui::ViewportBuilder::default()
        .with_title("NEST Program")
        .with_app_id("nest")
        .with_inner_size([w as f32, h as f32])
        .with_min_inner_size([800.0, 450.0])
        .with_fullscreen(opts.fullscreen);
    if let Some(icon) = icon {
        vp = vp.with_icon(icon);
    }
    let native = eframe::NativeOptions { viewport: vp, ..Default::default() };
    let outcome = Arc::new(Mutex::new(Outcome::default()));
    let out2 = Arc::clone(&outcome);
    eframe::run_native(
        "NEST Program",
        native,
        Box::new(move |cc| Ok(Box::new(NestApp::new(cc, l, &opts, out2)))),
    )
    .map_err(|e| format!("Could not open the NEST window: {e}"))?;
    let o = *outcome.lock().unwrap();
    Ok(o)
}

/// Headless screenshots for development and tests: set `NEST_SNAPSHOT=/path/out.png` and
/// optionally `NEST_SNAPSHOT_STATE="screen=coll;sel=ac3;tab=1;scope=unified;modal=1;
/// boot=1;prompt=playstation;topfocus=2;frames=90"`. NEST captures the window after the
/// given number of frames (default 90), writes the PNG and exits.
mod snapshot {
    use super::{NestApp, Screen};
    use eframe::egui;
    use std::path::PathBuf;

    pub struct Plan {
        out: PathBuf,
        frames: u32,
        seen: u32,
        requested: bool,
        kv: Vec<(String, String)>,
    }

    impl Plan {
        pub fn from_env() -> Option<Plan> {
            let out = PathBuf::from(std::env::var_os("NEST_SNAPSHOT")?);
            let spec = std::env::var("NEST_SNAPSHOT_STATE").unwrap_or_default();
            let kv: Vec<(String, String)> = spec
                .split(';')
                .filter_map(|p| p.split_once('=').map(|(k, v)| (k.trim().to_string(), v.trim().to_string())))
                .collect();
            let frames = kv.iter().find(|(k, _)| k == "frames").and_then(|(_, v)| v.parse().ok()).unwrap_or(90);
            Some(Plan { out, frames, seen: 0, requested: false, kv })
        }

        pub fn get(&self, key: &str) -> Option<&str> {
            self.kv.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
        }

        pub fn apply(&self, app: &mut NestApp) {
            if let Some(s) = self.get("screen") {
                app.screen = match s {
                    "title" => Screen::Title,
                    "mis" => Screen::Mis,
                    "mods" => Screen::Mods,
                    "settings" => Screen::Settings,
                    _ => Screen::Coll,
                };
            }
            if let Some(id) = self.get("sel") {
                if let Some(i) = app.titles().iter().position(|t| t["id"] == id) {
                    app.sel_idx = i;
                }
            }
            if let Some(v) = self.get("tab").and_then(|v| v.parse().ok()) {
                app.set_tab = v;
            }
            if let Some(v) = self.get("row").and_then(|v| v.parse().ok()) {
                app.set_row = v;
            }
            if let Some(v) = self.get("scope") {
                app.set_scope = v.to_string();
            }
            if self.get("modal") == Some("1") {
                app.disc_modal = true;
            }
            if self.get("boot") != Some("1") {
                super::screens::boot::skip_silently(app);
            }
            if let Some(v) = self.get("topfocus").and_then(|v| v.parse().ok()) {
                app.top_focus = Some(v);
            }
            if let Some(p) = self.get("prompt") {
                app.input.kind = super::input::InputKind::Gamepad;
                app.input.pad_style = Some(match p {
                    "playstation" => super::input::PadStyle::PlayStation,
                    "switch" => super::input::PadStyle::Switch,
                    _ => super::input::PadStyle::Xbox,
                });
            }
            if let Some(msg) = self.get("toast") {
                app.toast_for(msg, false, 60_000);
            }
            if let Some(k) = self.get("binding") {
                app.binding_key = Some(k.to_string());
            }
        }

        /// Counts frames and captures once `frames` have passed and no texture is still loading.
        pub fn frame(&mut self, ctx: &egui::Context, loading: bool) {
            self.seen += 1;
            ctx.request_repaint();
            if self.seen >= self.frames && !loading && !self.requested {
                self.requested = true;
                let (out, c2) = (self.out.clone(), ctx.clone());
                let cb = egui::ScreenshotCallback::new(move |img| {
                    let [w, h] = img.resolution();
                    let bytes: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
                    if let Some(buf) = image::RgbaImage::from_raw(w as u32, h as u32, bytes) {
                        if let Err(e) = buf.save(&out) {
                            eprintln!("NEST snapshot: {e}");
                        }
                    }
                    c2.send_viewport_cmd(egui::ViewportCommand::Close);
                    c2.request_repaint();
                });
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(cb));
            }
        }
    }
}
