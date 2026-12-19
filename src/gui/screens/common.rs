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

/// `playableTitles`: titles with a release (the ones that have settings).
pub fn playable_titles(app: &NestApp) -> Vec<Value> {
    app.titles().iter().filter(|t| !t["release"].is_null()).cloned().collect()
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
    if t["release"].is_null() {
        "unified".into()
    } else {
        s(&t["id"]).into()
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

/// `primaryActionFor`.
pub fn primary_action_for(t: &Value) -> (Primary, String, CtaStyle) {
    if t["status"] != "playable" {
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
    if t["disc"]["status"] != "verified" {
        return (Primary::Disc, "◎ SELECT DISC IMAGE".into(), CtaStyle::Warn);
    }
    (Primary::Play, "▶ LAUNCH".into(), CtaStyle::Plain)
}

/// `readinessLine`: (class: "ok" | "warn" | "bad" | "", text).
pub fn readiness_line(t: &Value) -> (&'static str, String) {
    let disc = &t["disc"];
    let dl = &t["download"];
    if t["status"] != "playable" {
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
        return ("warn", if m.is_empty() { "Select your PS2 disc image to play.".into() } else { m.into() });
    }
    if dl["update_available"] == true {
        return ("ok", format!("Ready · {} ✓ · Update v{} available.", s(&disc["boot"]), s(&dl["latest_version"])));
    }
    ("ok", format!("Ready for sortie · {} ✓", s(&disc["boot"])))
}

pub fn readiness_color(cls: &str) -> Color32 {
    match cls {
        "ok" => theme::OK,
        "warn" => theme::AMBER,
        "bad" => theme::BAD,
        _ => hex(0xcfe0f5),
    }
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
        if key == "fullscreen" {
            let eff = value
                .map(String::from)
                .unwrap_or_else(|| find_setting_row(app, "fullscreen").and_then(|r| r["default"].as_str().map(String::from)).unwrap_or("off".into()));
            app.set_fullscreen(eff == "on");
            return;
        }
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
            if key == "controller_layout" && app.set_scope != "unified" {
                if let Some(sup) = app.title_by_id(&app.set_scope).and_then(|g| g["supported_controller_layouts"].as_array()) {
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
    p.rect_filled(rect, 0.0, alpha(bg, o));
    p.rect_stroke(rect, 0.0, Stroke::new(1.0, alpha(border, o)), StrokeKind::Inside);
    draw::text(p, rect.center(), Align2::CENTER_CENTER, &label.to_uppercase(), Face::Orb700, size, alpha(col, o), 0.14);
    enabled && r.clicked()
}

/// `.cta`: the big slanted primary button (56px, Orbitron 900 18px). `ghost` is `.cta.ghost`.
/// Returns true on click.
pub fn cta(ui: &mut Ui, rect: Rect, label: &str, style: CtaStyle, ghost: bool, acc: Color32, focused: bool) -> bool {
    let r = hit(ui, rect, ("cta", label, rect.min.y as i32));
    let p = ui.painter();
    let hot = r.hovered() || focused;
    let pts = draw::slanted(rect, 16.0);
    let mirrored = vec![pts[0], pts[1], pts[2], pts[3], pts[4], pts[5]];
    let (bg, col) = if ghost {
        (if hot { rgba(255, 255, 255, 0.13) } else { rgba(255, 255, 255, 0.07) }, if hot { Color32::WHITE } else { hex(0xdce8f8) })
    } else {
        match style {
            CtaStyle::Dis => (rgba(255, 255, 255, 0.08), hex(0x6f8299)),
            CtaStyle::Live => (theme::ICE, hex(0x02050c)),
            CtaStyle::Warn => (theme::AMBER, hex(0x02050c)),
            CtaStyle::Plain => (acc, hex(0x02050c)),
        }
    };
    if !ghost && style != CtaStyle::Dis {
        draw::glow(p, rect, alpha(bg, if hot { 0.85 } else { 0.7 }), 30.0, 0.0);
    }
    let bg = if hot && !ghost && style != CtaStyle::Dis { brighten(bg, 1.12) } else { bg };
    p.add(egui::Shape::convex_polygon(mirrored, bg, if ghost && hot { Stroke::new(1.0, acc) } else { Stroke::NONE }));
    draw::text(p, Pos2::new(rect.min.x + 22.0, rect.center().y), Align2::LEFT_CENTER, label, Face::Orb900, 18.0, col, 0.2);
    r.clicked()
}

pub fn brighten(c: Color32, k: f32) -> Color32 {
    let f = |v: u8| ((v as f32 * k).min(255.0)) as u8;
    Color32::from_rgba_unmultiplied(f(c.r()), f(c.g()), f(c.b()), c.a())
}

/// The old `.field input`: a single-line path field. Returns true when Enter was pressed.
pub fn text_field(ui: &mut Ui, rect: Rect, buf: &mut String, hint: &str, id: &str) -> bool {
    let p = ui.painter().clone();
    p.rect_filled(rect, 0.0, rgba(2, 6, 14, 0.75));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(Vec2::new(12.0, 0.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
    let te = egui::TextEdit::singleline(buf)
        .id(egui::Id::unique(("nest-field", id)))
        .hint_text(egui::RichText::new(hint).color(hex(0x5d7190)))
        .font(theme::font(Face::Raj600, 16.0))
        .text_color(theme::TXT)
        .frame(egui::Frame::NONE)
        .desired_width(rect.width() - 24.0);
    let r = child.add(te);
    let focused = r.has_focus();
    p.rect_stroke(rect, 0.0, Stroke::new(1.0, if focused { theme::ACC } else { rgba(255, 255, 255, 0.16) }), StrokeKind::Inside);
    r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
}

// ---------------------------------------------------------------- box-art cases

/// `AR`: cover aspect by platform.
pub fn plat_ar(plat: &str) -> f32 {
    match plat {
        "PS1" => 1.0,
        "PS2" => 300.0 / 424.0,
        "PSP" => 300.0 / 510.0,
        _ => 0.7,
    }
}

/// `caseHTML` width for height `h`.
pub fn case_width(plat: &str, h: f32) -> f32 {
    ((h - 10.0) * plat_ar(plat)).round() + if plat == "PS1" { 15.0 } else { 12.0 }
}

/// Draw a game case (jewel case / keep case / UMD case) of height `h` at `rect.min`.
pub fn draw_case(p: &Painter, rect: Rect, plat: &str, tex: Option<&TextureHandle>, tint: Color32) {
    let (pad, radius) = match plat {
        "PS2" => ([7.0, 5.0, 5.0, 5.0], 5.0),
        "PS1" => ([12.0, 3.0, 3.0, 3.0], 2.0),
        _ => ([6.0, 6.0, 6.0, 6.0], 9.0),
    };
    let t = |c: Color32| alpha(c, tint.a() as f32 / 255.0);
    match plat {
        "PS2" => {
            draw::fill(p, rect, radius, t(hex(0x0b0c0f)));
            draw::gradient(p, Rect::from_min_size(rect.min, Vec2::new(rect.width() * 0.06, rect.height())).shrink2(Vec2::new(0.0, 2.0)), false, &[(0.0, t(Color32::BLACK)), (1.0, t(hex(0x16181d)))]);
            draw::stroke(p, rect, radius, 1.0, t(hex(0x2a2d35)));
        }
        "PS1" => {
            draw::fill(p, rect, radius, t(rgba(255, 255, 255, 0.08)));
            draw::gradient(p, Rect::from_min_size(rect.min, Vec2::new(rect.width() * 0.08, rect.height())), false, &[(0.0, t(rgba(220, 235, 255, 0.35))), (1.0, t(rgba(255, 255, 255, 0.12)))]);
            draw::stroke(p, rect, radius, 1.0, t(rgba(255, 255, 255, 0.35)));
        }
        _ => {
            draw::fill(p, rect, radius, t(hex(0x0b0c0f)));
            draw::gradient(p, rect.shrink(2.0), true, &[(0.0, t(hex(0x1b1d22))), (1.0, t(hex(0x0b0c0f)))]);
            draw::stroke(p, rect, radius, 1.0, t(hex(0x33363f)));
        }
    }
    let cov = Rect::from_min_max(Pos2::new(rect.min.x + pad[0], rect.min.y + pad[1]), Pos2::new(rect.max.x - pad[2], rect.max.y - pad[3]));
    draw::fill(p, cov, 1.0, t(hex(0x080e1a)));
    if let Some(tex) = tex {
        draw::image_cover(p, tex, cov, 0.5, 0.3, tint);
    }
    // Plastic sheen (`.case:after`): a diagonal highlight, approximated left→right.
    draw::gradient(p, rect, false, &[(0.0, t(rgba(255, 255, 255, 0.22))), (0.28, t(rgba(255, 255, 255, 0.05))), (0.42, Color32::TRANSPARENT), (0.7, Color32::TRANSPARENT), (1.0, t(rgba(255, 255, 255, 0.06)))]);
}

// ---------------------------------------------------------------- emblem

/// The NEST emblem (`emblemSVG`) centered at `c`, `sz` px across. Sizes ≥ 120 also get the
/// ring lettering, which the title screen draws itself.
pub fn emblem(p: &Painter, c: Pos2, sz: f32, eras: &Value) {
    let r = sz / 2.0;
    let ring = r - 6.0;
    // Dotted orange ring (`stroke-dasharray="1 5"`).
    let n = ((2.0 * std::f32::consts::PI * ring) / 6.0).floor().max(8.0) as usize;
    for i in 0..n {
        let a = i as f32 / n as f32 * std::f32::consts::TAU;
        p.circle_filled(c + Vec2::angled(a) * ring, 1.0, hex(0xff8a3a));
    }
    p.circle_filled(c, ring - 1.0, hex(0x07090e));
    let inner = (ring - 34.0 * (sz / 230.0)).max(4.0);
    // Radial gradient #16345c → #050d1c, approximated with rings.
    for i in (1..=8).rev() {
        let t = i as f32 / 8.0;
        let col = lerp_color(hex(0x16345c), hex(0x050d1c), t);
        p.circle_filled(c, inner * t, col);
    }
    p.circle_stroke(c, inner, Stroke::new(if sz > 100.0 { 2.0 } else { 1.3 }, Color32::WHITE));
    let es = eras.as_array().map(Vec::as_slice).unwrap_or(&[]);
    for (i, e) in es.iter().enumerate() {
        let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::TAU / es.len().max(1) as f32;
        let rr = if sz >= 120.0 { ring - 62.0 } else { ring * 0.56 };
        p.circle_filled(c + Vec2::angled(a) * rr, sz * 0.038, e["acc"].as_str().map(parse_hex).unwrap_or(theme::ACC));
    }
    let hexpts: Vec<Pos2> = (0..6)
        .map(|i| {
            let a = std::f32::consts::PI / 6.0 + i as f32 * std::f32::consts::PI / 3.0;
            c + Vec2::angled(a) * sz * 0.14
        })
        .collect();
    p.add(egui::Shape::closed_line(hexpts, Stroke::new(if sz > 100.0 { 3.0 } else { 1.6 }, theme::ACC)));
    // Tilted orbit ellipse.
    let (rx, ry) = (ring * 0.68, sz * 0.08);
    let rot = (-20f32).to_radians();
    let pts: Vec<Pos2> = (0..64)
        .map(|i| {
            let a = i as f32 / 64.0 * std::f32::consts::TAU;
            let (x, y) = (a.cos() * rx, a.sin() * ry);
            c + Vec2::new(x * rot.cos() - y * rot.sin(), x * rot.sin() + y * rot.cos())
        })
        .collect();
    p.add(egui::Shape::closed_line(pts, Stroke::new(if sz > 100.0 { 2.5 } else { 1.4 }, theme::ICE)));
    p.circle_filled(c, sz * 0.055, theme::MARS);
}

pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_unmultiplied(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()), l(a.a(), b.a()))
}

// ---------------------------------------------------------------- scope bar

/// `renderScopeBar` for Mods and Settings: ALL GAMES (UNIFIED) plus one pill per playable
/// game, and on the right the sync status with SYNC ALL NOW / SWITCH TO CUSTOM / RE-SYNC.
pub fn scope_bar(app: &mut NestApp, ui: &mut Ui, stage: &crate::gui::Stage, acc: Color32) {
    let p = ui.painter().clone();
    let (left, right) = (stage.rect.min.x + stage.pad_x, stage.rect.min.x + stage.w - stage.pad_x);
    let top = stage.rect.min.y + 92.0;
    let cy = top + 21.0;
    p.line_segment([Pos2::new(left, top + 52.0), Pos2::new(right, top + 52.0)], Stroke::new(1.0, rgba(255, 255, 255, 0.1)));
    let lbl = draw::text(&p, Pos2::new(left, cy), Align2::LEFT_CENTER, "SCOPE", Face::Orb700, 12.0, hex(0x7f93b0), 0.26);
    let mut x = lbl.max.x + 0.26 * 12.0 + 8.0 + 10.0;

    let playables = playable_titles(app);
    let mut pills: Vec<(String, String, Color32)> = vec![("unified".into(), "ALL GAMES (UNIFIED)".into(), Color32::TRANSPARENT)];
    for g in &playables {
        pills.push((s(&g["id"]).into(), format!("{} · {}", s(&g["code"]), s(&g["short_name"])).to_uppercase(), acc_of(g)));
    }
    let mut picked = None;
    for (id, label, gacc) in &pills {
        let on = app.set_scope == *id;
        let w = draw::text_width(&p, label, Face::Orb700, 13.0, 0.14) + 32.0 + 15.0 + 2.0;
        let rect = Rect::from_min_size(Pos2::new(x, cy - 18.0), Vec2::new(w, 36.0));
        let r = hit(ui, rect, ("scope", id.as_str()));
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
        p.circle_filled(Pos2::new(rect.min.x + 16.0 + 3.5, cy), 3.5, dot);
        draw::text(&p, Pos2::new(rect.min.x + 16.0 + 15.0, cy), Align2::LEFT_CENTER, label, Face::Orb700, 13.0, col, 0.14);
        if r.clicked() {
            picked = Some(id.clone());
        }
        x += w + 10.0;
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
    let mut rx = right;
    if let Some(b) = btn {
        let w = smbtn_width(&p, b, 12.0, 14.0);
        let rect = Rect::from_min_size(Pos2::new(rx - w, cy - 18.0), Vec2::new(w, 36.0));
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
        rx -= w + 10.0;
    }
    if !text.is_empty() {
        draw::text(&p, Pos2::new(rx, cy), Align2::RIGHT_CENTER, &text, Face::Raj600, 14.0, color, 0.12);
    }

    if let Some(id) = picked {
        app.set_scope = id;
        app.set_row = 0;
        app.binding_key = None;
        app.sfx(Sfx::Tab);
    }
}
