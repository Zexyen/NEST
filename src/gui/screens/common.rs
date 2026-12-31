//! Helpers shared by several screens: ports of the old UI's `primaryActionFor`,
//! `runPrimary`, `readinessLine`, `jumpEra`, settings helpers, box-art cases, the emblem,
//! and the small `.smbtn` / `.cta` / text-field widgets.

use crate::api;
use crate::gui::audio::Sfx;
use crate::gui::draw;
use crate::gui::theme::{self, alpha, hex, parse_hex, rgba, Face};
use crate::gui::{NestApp, Screen};
use eframe::egui::{self, Align2, Color32, CursorIcon, Painter, Pos2, Rect, Response, Sense, Stroke, StrokeKind, TextureHandle, Ui, Vec2};
use serde_json::{json, Value};
use std::sync::Arc;

// ---------------------------------------------------------------- formatting

pub fn format_time(secs: f64) -> String {
    let s = secs.max(0.0).floor() as u64;
    if s == 0 {
        return "--".into();
    }
    let (h, m) = (s / 3600, (s % 3600) / 60);
    if h > 0 {
        format!("{h} h {m:02} m")
    } else {
        format!("{} m", m.max(1))
    }
}

pub fn format_bytes(n: f64) -> String {
    if n <= 0.0 {
        String::new()
    } else if n >= 1e9 {
        format!("{:.2} GB", n / 1e9)
    } else {
        format!("{:.1} MB", n / 1e6)
    }
}

pub fn s<'a>(v: &'a Value) -> &'a str {
    v.as_str().unwrap_or("")
}

// ---------------------------------------------------------------- titles & eras

/// `accOf`: the title's accent color.
pub fn acc_of(t: &Value) -> Color32 {
    let c = &t["cover"];
    if c["light"] == true {
        return hex(0x7fb2e6);
    }
    c["acc"].as_str().map(parse_hex).unwrap_or(theme::ACC)
}

/// `eraOf`: the era entry for a key (or a placeholder).
pub fn era_of(app: &NestApp, key: &str) -> Value {
    app.s["eras"]
        .as_array()
        .and_then(|e| e.iter().find(|e| e["key"] == key).cloned())
        .unwrap_or_else(|| json!({ "key": key, "name": key.to_uppercase(), "acc": "#3fb4ff", "plat": "", "years": "" }))
}

/// Whether NEST has settings for a title: it has a port, and that doesn't keep its own like VENIDE does.
pub fn has_settings(t: &Value) -> bool {
    !t["release"].is_null() && t["own_setup"].is_null()
}

/// `playableTitles`: the titles that have settings.
pub fn playable_titles(app: &NestApp) -> Vec<Value> {
    app.titles().iter().filter(|t| has_settings(t)).cloned().collect()
}

/// `jumpEra`: select the first title of the previous/next era.
pub fn jump_era(app: &mut NestApp, dir: i32) {
    let eras = app.s["eras"].as_array().cloned().unwrap_or_default();
    if eras.is_empty() {
        return;
    }
    let cur_era = app.cur()["era"].clone();
    let idx = eras.iter().position(|e| e["key"] == cur_era).unwrap_or(0) as i32;
    let n = eras.len() as i32;
    let next = &eras[((idx + dir + n) % n) as usize];
    if let Some(first) = app.titles().iter().position(|t| t["era"] == next["key"]) {
        if first != app.sel_idx {
            app.sel_idx = first;
            app.sfx(Sfx::Tab);
        }
    }
}

/// The title the Mods and Settings screens are tinted for.
pub fn scope_title(app: &NestApp) -> Value {
    if app.set_scope != "unified" {
        if let Some(t) = app.title_by_id(&app.set_scope) {
            return t.clone();
        }
    }
    app.cur().clone()
}

/// Settings scope for the selected game (`cur.release ? cur.id : "unified"`).
pub fn scope_for_cur(app: &NestApp) -> String {
    let t = app.cur();
    if has_settings(t) {
        s(&t["id"]).into()
    } else {
        "unified".into()
    }
}

// ---------------------------------------------------------------- primary action

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Primary {
    Disabled,
    Running,
    Cancel,
    Install,
    Disc,
    Play,
}

/// Button style class of the old `.cta` (`dis`, `live`, `warn`, or plain).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CtaStyle {
    Plain,
    Dis,
    Live,
    Warn,
}

/// Whether there's something to play or download. A port in development counts once it has a release for this
/// system, or a local build was picked with LOCATE EXE.
fn available(t: &Value) -> bool {
    let dl = &t["download"];
    t["status"] == "playable"
        || (t["status"] == "dev" && (t["installed"] == true || dl["busy"] == true || !dl["asset_name"].is_null()))
}

/// `primaryActionFor`.
pub fn primary_action_for(t: &Value) -> (Primary, String, CtaStyle) {
    if !available(t) {
        let lbl = if t["status"] == "dev" { "IN DEVELOPMENT" } else { "NOT YET RECOMPILED" };
        return (Primary::Disabled, lbl.into(), CtaStyle::Dis);
    }
    if t["running"] == true {
        return (Primary::Running, "● RUNNING".into(), CtaStyle::Live);
    }
    if t["download"]["busy"] == true {
        return (Primary::Cancel, "✕ CANCEL DOWNLOAD".into(), CtaStyle::Warn);
    }
    if t["installed"] != true {
        let app = t["release"]["app_name"].as_str().or(t["code"].as_str()).unwrap_or("");
        return (Primary::Install, format!("⬇ DOWNLOAD {}", app.to_uppercase()), CtaStyle::Plain);
    }
    if t["disc"]["status"] == "first_run" {
        return (Primary::Play, "▶ SET UP".into(), CtaStyle::Plain);
    }
    if t["disc"]["status"] != "verified" {
        return (Primary::Disc, "◎ SELECT DISC IMAGE".into(), CtaStyle::Warn);
    }
    (Primary::Play, "▶ LAUNCH".into(), CtaStyle::Plain)
}

/// `readinessLine`: (class: "ok" | "warn" | "bad" | "", text).
pub fn readiness_line(t: &Value) -> (&'static str, String) {
    let disc = &t["disc"];
    let dl = &t["download"];
    if !available(t) {
        if disc["status"] == "verified" {
            return ("ok", format!("Disc verified ({}). Slot reserved for future recomp.", s(&disc["boot"])));
        }
        return ("", "Recomp not released yet. You can still assign your disc in Mission Briefing.".into());
    }
    if t["running"] == true {
        return ("ok", format!("{} is currently running.", s(&t["name"])));
    }
    if dl["busy"] == true {
        let m = s(&dl["message"]);
        return ("warn", if m.is_empty() { "Working...".into() } else { m.into() });
    }
    if !dl["error"].is_null() && dl["error"] != "" {
        let m = dl["message"].as_str().filter(|m| !m.is_empty()).unwrap_or(s(&dl["error"]));
        return ("bad", m.into());
    }
    if t["installed"] != true {
        let v = match dl["latest_version"].as_str() {
            Some(v) if !v.is_empty() => format!("v{v} ({})", format_bytes(dl["asset_size"].as_f64().unwrap_or(0.0))),
            _ => "GitHub release".into(),
        };
        return ("warn", format!("Not installed yet · {v} ready to download."));
    }
    if disc["status"] != "verified" {
        let m = s(&disc["message"]);
        let plat = s(&t["plat"]);
        let plat = if plat.is_empty() { "game" } else { plat };
        return ("warn", if m.is_empty() { format!("Select your {plat} disc image to play.") } else { m.into() });
    }
    if dl["update_available"] == true {
        return ("ok", format!("Ready · {} ✓ · Update v{} available.", s(&disc["boot"]), s(&dl["latest_version"])));
    }
    ("ok", format!("Ready for sortie · {} ✓", s(&disc["boot"])))
}

/// `statusBadge`: (label, dot color).
pub fn status_badge(t: &Value) -> (String, Color32) {
    if t["running"] == true {
        return ("RUNNING".into(), theme::ICE);
    }
    match t["status"].as_str() {
        Some("playable") => {
            let ver = match (t["installed_version"].as_str(), t["download"]["latest_version"].as_str()) {
                (Some(v), _) if !v.is_empty() => format!(" · v{v}"),
                (_, Some(v)) if !v.is_empty() => format!(" · v{v}"),
                _ => String::new(),
            };
            (format!("PLAYABLE{ver}"), theme::OK)
        }
        Some("dev") => ("IN DEVELOPMENT".into(), theme::AMBER),
        _ => ("PLANNED".into(), hex(0x7f93b0)),
    }
}

/// Pick a disc image for `game` with the file dialog, then verify it (in the background).
pub fn browse_disc(app: &mut NestApp, game: &str) {
    let game = game.to_string();
    app.api_bg("game/disc/browse", json!({ "game": game }), move |app, j| {
        if let Some(path) = j["path"].as_str().filter(|p| !p.is_empty()) {
            verify_disc(app, &game, path);
        }
    });
}

/// Verify a disc image path for `game` (hashing runs in the background).
pub fn verify_disc(app: &mut NestApp, game: &str, path: &str) {
    app.toast_for("Verifying disc image...", false, 15000);
    app.api_bg("game/disc", json!({ "game": game, "path": path }), |app, r| {
        if let Some(d) = r.get("disc") {
            app.toast(s(&d["message"]), d["status"] != "verified");
        }
    });
}

/// Scan a disc folder (in the background).
pub fn scan_disc_folder(app: &mut NestApp, path: &str) {
    app.toast_for("Scanning disc folder...", false, 15000);
    app.api_bg("disc-folder", json!({ "path": path }), |app, r| {
        if let Some(m) = r["scan"]["message"].as_str() {
            app.toast(m, false);
        }
    });
}

/// `runPrimary`.
pub fn run_primary(app: &mut NestApp, kind: Primary) {
    let t = app.cur().clone();
    let (id, name) = (s(&t["id"]).to_string(), s(&t["name"]).to_string());
    match kind {
        Primary::Disabled => app.sfx(Sfx::Denied),
        Primary::Running => app.toast(&format!("{name} is already running."), false),
        Primary::Install => {
            app.sfx(Sfx::Confirm);
            app.toast(&format!("Starting download for {}...", s(&t["release"]["app_name"])), false);
            app.api("game/install", json!({ "game": id }));
        }
        Primary::Cancel => {
            app.sfx(Sfx::Back);
            app.api("game/install/cancel", json!({ "game": id }));
            app.toast("Cancelling download...", false);
        }
        Primary::Disc => {
            app.sfx(Sfx::Confirm);
            app.go(Screen::Mis);
            browse_disc(app, &id);
        }
        Primary::Play => app.launch(&id, &name),
    }
}

// ---------------------------------------------------------------- settings helpers

/// `activeSettingsValues`.
pub fn active_settings_values(app: &NestApp) -> Value {
    if app.set_scope == "unified" {
        return app.s["unified_settings"].clone();
    }
    app.title_by_id(&app.set_scope).map(|g| g["settings"]["values"].clone()).unwrap_or(json!({}))
}

/// `settingLocked`: per-game settings are locked while that game runs.
pub fn setting_locked(app: &NestApp) -> bool {
    app.set_scope != "unified" && app.title_by_id(&app.set_scope).is_some_and(|g| g["settings"]["locked"] == true)
}

/// `findSettingRow`.
pub fn find_setting_row(app: &NestApp, key: &str) -> Option<Value> {
    app.s["catalog"]["tabs"].as_array()?.iter().find_map(|tab| tab["rows"].as_array()?.iter().find(|r| r["key"] == key).cloned())
}

/// A setting's current value as a string (`key in vals ? vals[key] : row.default`).
pub fn setting_value(vals: &Value, row: &Value) -> String {
    let key = s(&row["key"]);
    let v = if vals.get(key).is_some_and(|v| !v.is_null()) { &vals[key] } else { &row["default"] };
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// `setSettingValue`: `value` None resets to default.
pub fn set_setting_value(app: &mut NestApp, key: &str, value: Option<&str>) {
    if setting_locked(app) {
        app.sfx(Sfx::Denied);
        app.toast("Close the running game before changing settings.", true);
        return;
    }
    let v = value.map(Value::from).unwrap_or(Value::Null);
    if app.set_scope == "unified" {
        let Some(r) = app.api("settings/unified", json!({ "key": key, "value": v })) else { return };
        let n = r["sync"]["synced"].as_array().map_or(0, Vec::len);
        if n > 0 {
            app.toast_for(&format!("Synced setting to {n} game(s)."), false, 2000);
        }
    } else {
        let game = app.set_scope.clone();
        app.api("game/settings", json!({ "game": game, "key": key, "value": v }));
    }
}

/// `stepSetting`: cycle a choice or step a slider by `dir`.
pub fn step_setting(app: &mut NestApp, key: &str, dir: i32) {
    let Some(r) = find_setting_row(app, key) else { return };
    let vals = active_settings_values(app);
    let cur = setting_value(&vals, &r);
    match r["kind"].as_str() {
        Some("choice") => {
            let mut options: Vec<String> = r["values"].as_array().map(|v| v.iter().map(|x| s(x).to_string()).collect()).unwrap_or_default();
            if app.set_scope != "unified" {
                if let Some(sup) = app.title_by_id(&app.set_scope).and_then(|g| crate::ini::supported_values(g, key)) {
                    options.retain(|o| sup.iter().any(|v| v == o.as_str()));
                }
            }
            if options.is_empty() {
                return;
            }
            let n = options.len() as i32;
            let idx = options.iter().position(|o| *o == cur).unwrap_or(0) as i32;
            let next = options[((idx + dir + n) % n) as usize].clone();
            app.sfx(Sfx::Step);
            set_setting_value(app, key, Some(&next));
        }
        Some("slider") => {
            let f = |v: &Value| v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok()));
            let (min, max, step) = (f(&r["min"]).unwrap_or(0.0), f(&r["max"]).unwrap_or(100.0), f(&r["step"]).unwrap_or(1.0));
            let num = cur.parse::<f64>().ok().or_else(|| f(&r["default"])).unwrap_or(min);
            let next = (min + ((num + dir as f64 * step - min) / step).round() * step).clamp(min, max);
            if next != num {
                app.sfx(Sfx::Step);
                let txt = if next.fract() == 0.0 { format!("{}", next as i64) } else { format!("{next}") };
                set_setting_value(app, key, Some(&txt));
            }
        }
        _ => {}
    }
}

// ---------------------------------------------------------------- textures

/// Box art texture for a title (user override or bundled), keyed by its `cover_url` so a
/// changed cover reloads.
pub fn cover_tex(app: &mut NestApp, ctx: &egui::Context, t: &Value) -> Option<TextureHandle> {
    let key = t["cover_url"].as_str()?.to_string();
    let (l, id) = (Arc::clone(&app.l), s(&t["id"]).to_string());
    app.tex.get(ctx, &key, move || api::cover_bytes(&l, &id))
}

// ---------------------------------------------------------------- widgets

/// Clickable area with a pointing-hand cursor.
pub fn hit(ui: &mut Ui, rect: Rect, id: impl std::hash::Hash + std::fmt::Debug) -> Response {
    let r = ui.interact(rect, ui.scope_id().with(id), Sense::click());
    if r.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    r
}

/// Width of a `.smbtn` with this label.
pub fn smbtn_width(p: &Painter, label: &str, size: f32, pad: f32) -> f32 {
    draw::text_width(p, &label.to_uppercase(), Face::Orb700, size, 0.14) + 2.0 * pad + 2.0
}

/// `.smbtn` (36px tall, Orbitron 700 12px). `accent` is `.smbtn.accent`. Returns true on click.
pub fn smbtn(ui: &mut Ui, rect: Rect, label: &str, accent: bool, acc: Color32, enabled: bool) -> bool {
    smbtn_sized(ui, rect, label, accent, acc, enabled, 12.0)
}

pub fn smbtn_sized(ui: &mut Ui, rect: Rect, label: &str, accent: bool, acc: Color32, enabled: bool, size: f32) -> bool {
    let r = if enabled { hit(ui, rect, ("smbtn", label, rect.min.x as i32, rect.min.y as i32)) } else { ui.interact(rect, ui.scope_id().with(("smbtn-d", label)), Sense::hover()) };
    let p = ui.painter();
    let o = if enabled { 1.0 } else { 0.4 };
    let hot = enabled && r.hovered();
    let (bg, border, col) = if accent {
        (acc, acc, hex(0x02050c))
    } else if hot {
        (alpha(acc, 0.28), acc, Color32::WHITE)
    } else {
        (rgba(255, 255, 255, 0.07), rgba(255, 255, 255, 0.18), hex(0xdce8f8))
    };
    let fade = |c: Color32| c.gamma_multiply(o);
    p.rect_filled(rect, 0.0, fade(bg));
    p.rect_stroke(rect, 0.0, Stroke::new(1.0, fade(border)), StrokeKind::Inside);
    draw::text(p, rect.center(), Align2::CENTER_CENTER, &label.to_uppercase(), Face::Orb700, size, fade(col), 0.14);
    enabled && r.clicked()
}

pub fn brighten(c: Color32, k: f32) -> Color32 {
    let f = |v: u8| ((v as f32 * k).min(255.0)) as u8;
    Color32::from_rgba_unmultiplied(f(c.r()), f(c.g()), f(c.b()), c.a())
}

/// The old `.field input`: a single-line path field, focused border in the screen accent.
/// Returns true when Enter was pressed.
pub fn text_field(ui: &mut Ui, rect: Rect, buf: &mut String, hint: &str, id: &str, acc: Color32) -> bool {
    let p = ui.painter().clone();
    p.rect_filled(rect, 0.0, rgba(2, 8, 18, 0.88));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(Vec2::new(12.0, 0.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
    let te = egui::TextEdit::singleline(buf)
        .id(egui::Id::unique(("nest-field", id)))
        .hint_text(egui::RichText::new(hint).font(theme::font(Face::Raj600, 15.0)).color(hex(0x5a708c)))
        .font(theme::font(Face::Raj600, 15.0))
        .text_color(theme::TXT)
        .frame(egui::Frame::NONE)
        .desired_width(rect.width() - 24.0)
        // Keep focus through Escape (egui drops it before NEST sees the key, which then read
        // as Back); Escape only leaves the field, as in the old UI.
        .event_filter(egui::EventFilter { escape: true, horizontal_arrows: true, vertical_arrows: true, ..Default::default() });
    let r = child.add(te);
    if r.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        r.surrender_focus();
    }
    let focused = r.has_focus();
    p.rect_stroke(rect, 0.0, Stroke::new(1.0, if focused { acc } else { rgba(95, 168, 255, 0.32) }), StrokeKind::Inside);
    r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
}

// ---------------------------------------------------------------- box-art cases

/// Platform badge color shared across Collection and Disc Library.
pub fn plat_color(plat: &str) -> Color32 {
    match plat {
        "PS1" => hex(0xff9b3a),
        "PS2" => hex(0x5fa8ff),
        "PSP" => hex(0xd7dee6),
        "PS3" => hex(0xa87bff),
        "X360" => hex(0x9bd03f),
        _ => theme::DIM,
    }
}

/// `AR`: cover aspect by platform.
pub fn plat_ar(plat: &str) -> f32 {
    match plat {
        "PS1" => 1.0,
        "PS2" => 300.0 / 424.0,
        "PSP" => 300.0 / 510.0,
        // VENIDE's covers are the PS3 ones
        "PS3" | "X360" => 300.0 / 348.0,
        _ => 0.7,
    }
}

/// `caseHTML` width for height `h`.
pub fn case_width(plat: &str, h: f32) -> f32 {
    ((h - 10.0) * plat_ar(plat)).round() + if plat == "PS1" { 15.0 } else { 12.0 }
}

pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_unmultiplied(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()), l(a.a(), b.a()))
}

// ---------------------------------------------------------------- scope bar

/// Compact scope pill label for a title (e.g. `AC2`, `AC2:AA`, `AC3`, `SL`).
pub fn scope_pill_label(g: &Value) -> String {
    g["abbr"]
        .as_str()
        .filter(|v| !v.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| s(&g["id"]).to_uppercase())
}

struct ScopePillLayout {
    font_size: f32,
    pad_l: f32,
    dot_gap: f32,
    pad_r: f32,
    gap: f32,
}

const SCOPE_PILL_DEFAULT: ScopePillLayout = ScopePillLayout {
    font_size: 13.0,
    pad_l: 14.0,
    dot_gap: 7.0,
    pad_r: 14.0,
    gap: 8.0,
};

const SCOPE_PILL_COMPACT: ScopePillLayout = ScopePillLayout {
    font_size: 11.0,
    pad_l: 11.0,
    dot_gap: 5.0,
    pad_r: 11.0,
    gap: 5.0,
};

impl ScopePillLayout {
    fn lerp(a: &Self, b: &Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        let l = |x: f32, y: f32| x + (y - x) * t;
        Self {
            font_size: l(a.font_size, b.font_size),
            pad_l: l(a.pad_l, b.pad_l),
            dot_gap: l(a.dot_gap, b.dot_gap),
            pad_r: l(a.pad_r, b.pad_r),
            gap: l(a.gap, b.gap),
        }
    }

    fn dot_radius(&self) -> f32 {
        if self.font_size >= 12.0 { 3.5 } else { 3.0 }
    }

    fn text_offset(&self) -> f32 {
        self.pad_l + self.dot_radius() * 2.0 + self.dot_gap
    }

    fn pad_total(&self) -> f32 {
        self.text_offset() + self.pad_r
    }
}

/// `renderScopeBar` for Mods and Settings: ALL GAMES plus one short-name pill per playable
/// game, and on the right the sync status with SYNC ALL NOW / SWITCH TO CUSTOM / RE-SYNC.
pub fn scope_bar(app: &mut NestApp, ui: &mut Ui, stage: &crate::gui::Stage, acc: Color32) {
    let p = ui.painter().clone();
    let (left, right) = (stage.rect.min.x + stage.pad_x, stage.rect.min.x + stage.w - stage.pad_x);
    let top = stage.rect.min.y + 92.0;
    let cy = top + 21.0;
    p.line_segment([Pos2::new(left, top + 52.0), Pos2::new(right, top + 52.0)], Stroke::new(1.0, rgba(255, 255, 255, 0.1)));
    let lbl = draw::text(&p, Pos2::new(left, cy), Align2::LEFT_CENTER, "SCOPE", Face::Orb700, 12.0, hex(0x7f93b0), 0.26);
    let x0 = lbl.max.x + 0.26 * 12.0 + 16.0;

    let playables = playable_titles(app);
    let mut pills: Vec<(String, String, String, Color32)> = vec![(
        "unified".into(),
        "ALL GAMES".into(),
        "All Games (Unified)".into(),
        Color32::TRANSPARENT,
    )];
    for g in &playables {
        let code = s(&g["code"]);
        let name = s(&g["name"]);
        let tip = if code.is_empty() { name.into() } else { format!("{code} · {name}") };
        pills.push((s(&g["id"]).into(), scope_pill_label(g), tip, acc_of(g)));
    }

    // Right side.
    let (text, color, btn, accent): (String, Color32, Option<&str>, bool) = if app.set_scope == "unified" {
        let synced = playables.iter().filter(|g| g["settings"]["use_unified"] == true).count();
        (format!("SYNCED TO {synced}/{} GAMES", playables.len()), hex(0x9eb5d0), Some("SYNC ALL NOW"), true)
    } else {
        match app.title_by_id(&app.set_scope).map(|g| g["settings"]["use_unified"] == true) {
            Some(true) => ("FOLLOWING UNIFIED PROFILE".into(), theme::OK, Some("SWITCH TO CUSTOM"), false),
            Some(false) => ("CUSTOM PER-GAME OVERRIDE".into(), theme::AMBER, Some("RE-SYNC TO UNIFIED"), true),
            None => (String::new(), theme::DIM, None, false),
        }
    };

    let width = |t: &str, face: Face, size: f32, em: f32| draw::text_width(&p, t, face, size, em);
    let longest = |t: &str, face: Face, size: f32, em: f32| t.split_whitespace().map(|w| width(w, face, size, em)).fold(0.0, f32::max);

    let btn_w = btn.map_or(0.0, |b| smbtn_width(&p, b, 12.0, 14.0));
    let btn_gap = if btn.is_some() { 14.0 } else { 0.0 };
    let status_right = right - btn_w - btn_gap;
    let status_gap = if text.is_empty() { 0.0 } else { 18.0 };
    let status_nat = if text.is_empty() { 0.0 } else { width(&text, Face::Raj600, 14.0, 0.12) };
    let status_min = if text.is_empty() { 0.0 } else { (status_nat * 0.55).max(longest(&text, Face::Raj600, 14.0, 0.12)).min(status_nat) };

    let measure_pills = |lay: &ScopePillLayout| -> (Vec<f32>, f32) {
        let ws: Vec<f32> = pills
            .iter()
            .map(|(_, l, _, _)| width(l, Face::Orb700, lay.font_size, 0.14) + lay.pad_total())
            .collect();
        let total = ws.iter().sum::<f32>() + lay.gap * pills.len().saturating_sub(1) as f32;
        (ws, total)
    };

    // Keep pills on one crisp line; if many titles exist, tighten padding/size smoothly so
    // the pills and the right-side status text never collide.
    let max_pills_w = (status_right - x0 - status_min - status_gap).max(0.0);
    let (mut lay, mut widths, mut pills_total) = {
        let (ws, tot) = measure_pills(&SCOPE_PILL_DEFAULT);
        (SCOPE_PILL_DEFAULT, ws, tot)
    };
    if pills_total > max_pills_w {
        let (ws_c, tot_c) = measure_pills(&SCOPE_PILL_COMPACT);
        if tot_c <= max_pills_w && pills_total > tot_c {
            let t = (pills_total - max_pills_w) / (pills_total - tot_c);
            lay = ScopePillLayout::lerp(&SCOPE_PILL_DEFAULT, &SCOPE_PILL_COMPACT, t);
            let (ws, tot) = measure_pills(&lay);
            widths = ws;
            pills_total = tot;
        } else {
            lay = SCOPE_PILL_COMPACT;
            widths = ws_c;
            pills_total = tot_c;
        }
    }

    let mut x = x0;
    let mut picked = None;
    let dot_r = lay.dot_radius();
    for (i, (id, label, tip, gacc)) in pills.iter().enumerate() {
        let on = app.set_scope == *id;
        let w = widths[i];
        let rect = Rect::from_min_size(Pos2::new(x, cy - 18.0), Vec2::new(w, 36.0));
        let r = hit(ui, rect, ("scope", id.as_str())).on_hover_text(tip);
        let pts = draw::parallelogram(rect, 8.0);
        if on {
            draw::glow(&p, rect, alpha(acc, 0.55), 18.0, 0.0);
            draw::poly(&p, pts, acc, Stroke::new(1.0, acc));
        } else {
            let border = if r.hovered() {
                rgba(255, 255, 255, 0.35)
            } else if *gacc != Color32::TRANSPARENT {
                alpha(*gacc, 0x44 as f32 / 255.0)
            } else {
                rgba(255, 255, 255, 0.14)
            };
            draw::poly(&p, pts, rgba(8, 18, 34, 0.65), Stroke::new(1.0, border));
        }
        let col = if on { hex(0x02050c) } else if r.hovered() { Color32::WHITE } else { hex(0x9eb5d0) };
        let dot = if on || *gacc == Color32::TRANSPARENT { col } else { *gacc };
        p.circle_filled(Pos2::new(rect.min.x + lay.pad_l + dot_r, cy), dot_r, dot);
        draw::text(&p, Pos2::new(rect.min.x + lay.text_offset(), cy), Align2::LEFT_CENTER, label, Face::Orb700, lay.font_size, col, 0.14);
        if r.clicked() {
            picked = Some(id.clone());
        }
        x += w + lay.gap;
    }

    if let Some(b) = btn {
        let rect = Rect::from_min_size(Pos2::new(right - btn_w, cy - 18.0), Vec2::new(btn_w, 36.0));
        if smbtn(ui, rect, b, accent, acc, true) {
            if app.set_scope == "unified" {
                app.sfx(Sfx::Confirm);
                if let Some(r) = app.api("settings/unified/sync", json!({})) {
                    let n = r["synced"].as_array().map_or(0, Vec::len);
                    app.toast(&format!("Synced unified settings to {n} game(s)."), false);
                }
            } else {
                let mode = if accent { "unified" } else { "custom" };
                let game = app.set_scope.clone();
                app.sfx(Sfx::Confirm);
                if app.api("game/settings/mode", json!({ "game": game, "mode": mode })).is_some() {
                    app.toast(if mode == "unified" { "Synced game back to Unified Settings." } else { "Switched game to Custom per-game settings." }, false);
                }
            }
        }
    }
    if !text.is_empty() {
        let pills_end = x0 + pills_total;
        let status_avail = (status_right - pills_end - status_gap).max(0.0);
        if status_nat <= status_avail {
            draw::text(&p, Pos2::new(status_right, cy), Align2::RIGHT_CENTER, &text, Face::Raj600, 14.0, color, 0.12);
        } else if status_avail > 20.0 {
            let mut job = egui::text::LayoutJob::default();
            job.append(
                &text,
                0.0,
                egui::TextFormat {
                    extra_letter_spacing: 0.12 * 14.0,
                    font_id: theme::font(Face::Raj600, 14.0),
                    color,
                    ..Default::default()
                },
            );
            job.wrap.max_width = status_avail;
            job.halign = egui::Align::RIGHT;
            let g = p.layout_job(job);
            p.galley(Pos2::new(status_right, cy - g.size().y / 2.0), g, color);
        }
    }

    if let Some(id) = picked {
        if id == "unified" || app.set_scope == "unified" {
            app.set_tab = 0;
        }
        app.set_scope = id;
        app.set_row = 0;
        app.binding_key = None;
        app.sfx(Sfx::Tab);
    }
}

// ---------------------------------------------------------------- Mods / Settings chrome

/// `.subbg` + `.subgrid`: navy with an accent-tinted radial glow toward the top right and a
/// faint 44px grid.
pub fn sub_bg(p: &Painter, r: Rect, acc: Color32) {
    let outer = hex(0x030711);
    p.rect_filled(r, 0.0, outer);
    let inner = lerp_color(hex(0x071528), acc, 0.18);
    let c = Pos2::new(r.min.x + r.width() * 0.72, r.min.y + r.height() * 0.28);
    draw::radial(p, c, r.width() * 0.8 * 0.72, r.height() * 0.6 * 0.72, &[(0.0, inner), (1.0, outer)]);
    let line = rgba(63, 180, 255, 0.04);
    let mut x = r.min.x;
    while x < r.max.x {
        p.rect_filled(Rect::from_min_size(Pos2::new(x, r.min.y), Vec2::new(1.0, r.height())), 0.0, line);
        x += 44.0;
    }
    let mut y = r.min.y;
    while y < r.max.y {
        p.rect_filled(Rect::from_min_size(Pos2::new(r.min.x, y), Vec2::new(r.width(), 1.0)), 0.0, line);
        y += 44.0;
    }
}

/// `.panel`: translucent navy box, accent-tinted border and the top-left accent bracket.
pub fn panel(p: &Painter, r: Rect, acc: Color32) {
    p.rect_filled(r, 0.0, rgba(6, 14, 28, 0.76));
    // color-mix(in srgb, acc 28%, rgba(255,255,255,.1)), mixed premultiplied like CSS.
    let a = 0.28 + 0.72 * 0.1;
    let mix = |c: u8| ((0.28 * c as f32 + 0.072 * 255.0) / a).round() as u8;
    p.rect_stroke(r, 0.0, Stroke::new(1.0, rgba(mix(acc.r()), mix(acc.g()), mix(acc.b()), a)), StrokeKind::Inside);
    let o = r.min - Vec2::splat(1.0);
    p.rect_filled(Rect::from_min_size(o, Vec2::new(16.0, 2.0)), 0.0, acc);
    p.rect_filled(Rect::from_min_size(o, Vec2::new(2.0, 16.0)), 0.0, acc);
}

/// `.panel h4` with its optional right-aligned `<span>`; `top` is the h4's top edge.
pub fn panel_h4(p: &Painter, left: f32, right: f32, top: f32, title: &str, aside: &str) {
    let (col, cy) = (hex(0x8bb4e2), top + 7.5);
    draw::text(p, Pos2::new(left, cy), Align2::LEFT_CENTER, title, Face::Orb700, 12.0, col, 0.26);
    if !aside.is_empty() {
        // The CSS box keeps the trailing letter spacing, so the ink stops one spacing short.
        draw::text(p, Pos2::new(right - 0.26 * 12.0, cy), Align2::RIGHT_CENTER, &aside.to_uppercase(), Face::Orb700, 12.0, col, 0.26);
    }
}
