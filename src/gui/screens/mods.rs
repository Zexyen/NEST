//! MODS & TEXTURES (`#s-mods`, `renderMods`): built-in enhancement switches, the custom
//! texture pack folder and per-game folder shortcuts, with an overview of every game's mods.

use super::common::{self, acc_of, active_settings_values, hit, lerp_color, playable_titles, s, set_setting_value, setting_locked, smbtn_width};
use crate::gui::audio::Sfx;
use crate::gui::chrome::{self, Hint};
use crate::gui::draw::{self, Btn};
use crate::gui::input::Nav;
use crate::gui::theme::{alpha, hex, rgba, Face};
use crate::gui::{NestApp, Screen, Stage};
use eframe::egui::{self, Align2, Color32, Painter, Pos2, Rect, Stroke, StrokeKind, Ui, Vec2};
use serde_json::{json, Value};

#[derive(Default)]
pub struct State {
    /// The texture folder field (`#mods-dir-input`).
    dir_buf: String,
    /// Scope and saved folder the field was last filled from; a change refills it like the
    /// old re-render did.
    dir_src: (String, String),
}

const ROW_H: f32 = 75.0;
const H4_H: f32 = 25.0;
const LN_H: f32 = 32.0;

pub fn show(app: &mut NestApp, ui: &mut Ui, stage: &Stage) {
    let acc = acc_of(&common::scope_title(app));
    let p = ui.painter().clone();
    common::sub_bg(&p, stage.rect, acc);

    let body = Rect::from_min_max(stage.at(stage.pad_x, 160.0), stage.at(stage.w - stage.pad_x, stage.h - 72.0));
    let side_w = (body.width() * 0.26).clamp(410.0, 520.0);
    let main = Rect::from_min_max(body.min, Pos2::new(body.max.x - side_w - 24.0, body.max.y));
    main_panel(app, ui, &p, main, acc);
    side_panels(app, &p, Rect::from_min_max(Pos2::new(body.max.x - side_w, body.min.y), body.max), acc);

    common::scope_bar(app, ui, stage, acc);
    chrome::topbar(app, ui, stage, acc);
    let hints = [Hint::new(Btn::X, "Settings"), Hint::new(Btn::Menu, "Menu"), Hint::new(Btn::B, "Collection").right()];
    match chrome::hints(app, ui, stage, &hints) {
        Some(0) => app.go(Screen::Settings),
        Some(1) => chrome::open_top_menu(app),
        Some(2) => app.go(Screen::Coll),
        _ => {}
    }
}

pub fn nav(app: &mut NestApp, a: Nav) {
    match a {
        Nav::Back => app.go(Screen::Coll),
        Nav::Briefing => app.go(Screen::Settings),
        _ => {}
    }
}

fn is_on(vals: &Value, key: &str) -> bool {
    vals[key].as_str().unwrap_or("on").eq_ignore_ascii_case("on")
}

fn main_panel(app: &mut NestApp, ui: &mut Ui, p: &Painter, r: Rect, acc: Color32) {
    common::panel(p, r, acc);
    let vals = active_settings_values(app);
    let locked = setting_locked(app);
    let game = (app.set_scope != "unified").then(|| app.title_by_id(&app.set_scope).cloned()).flatten();
    let hd_on = is_on(&vals, "hd_textures");
    let hd_scale = vals["hd_texture_scale"].as_str().filter(|v| !v.is_empty()).unwrap_or("4x").to_string();
    let on_off = |k: &str| if is_on(&vals, k) { "ON" } else { "OFF" };
    let can = |k: &str| !locked && game.as_ref().is_none_or(|g| crate::ini::supports_setting(g, k));

    let (left, right) = (r.min.x + 20.0, r.max.x - 20.0);
    let mut y = r.min.y + 16.0;
    let aside = game.as_ref().map_or("APPLIES TO ALL GAMES".to_string(), |g| s(&g["name"]).to_string());
    common::panel_h4(p, left, right, y, "BUILT-IN ENHANCEMENTS", &aside);
    y += H4_H;
    let rows = [
        ("hd_textures", hd_on, "HD Texture Pack (Built-in)", "Neural/edge-aware GPU upscaling with mipmaps and 16× anisotropic filtering. Press Tab in-game to compare.", on_off("hd_textures").to_string(), can("hd_textures")),
        ("hd_texture_scale", hd_scale == "4x", "HD Texture Upscale Factor", "4× gives sharpest armor and HUD detail; 2× uses less VRAM.", hd_scale.to_uppercase(), can("hd_texture_scale") && hd_on),
        ("hd_fonts", is_on(&vals, "hd_fonts"), "HD UI Fonts", "Replaces low-resolution PS2 menu, dialogue, and HUD fonts with custom HD typography.", on_off("hd_fonts").to_string(), can("hd_fonts")),
    ];
    let mut clicked = None;
    for (key, on, name, desc, val, enabled) in &rows {
        if mod_row(ui, p, Rect::from_min_max(Pos2::new(left, y), Pos2::new(right, y + ROW_H)), key, *on, name, desc, val, *enabled, acc) {
            clicked = Some(*key);
        }
        y += ROW_H;
    }
    y += 20.0;
    common::panel_h4(p, left, right, y, "CUSTOM TEXTURE PACK", "PCSX2 PNG / DDS");
    y += H4_H;
    let tp_on = is_on(&vals, "texture_pack");
    let tp_rect = Rect::from_min_max(Pos2::new(left, y), Pos2::new(right, y + ROW_H));
    if mod_row(ui, p, tp_rect, "texture_pack", tp_on, "Use Custom Texture Pack", "Loads replacement PNG/DDS files on top of built-in HD textures.", on_off("texture_pack"), can("texture_pack"), acc) {
        clicked = Some("texture_pack");
    }
    y += ROW_H + 14.0;

    if let Some(k) = clicked {
        let next = if k == "hd_texture_scale" {
            if hd_scale == "4x" { "2x" } else { "4x" }
        } else if is_on(&vals, k) {
            "off"
        } else {
            "on"
        };
        app.sfx(Sfx::Step);
        set_setting_value(app, k, Some(next));
    }

    let Some(game) = game else {
        let msg = "Select a specific game in the scope bar above to edit its custom texture pack folder, open its mods/saves directory, or clear its shader cache.";
        draw::paragraph(p, Pos2::new(left, y + 3.0), right - left, msg, Face::Raj500, 16.0, hex(0x8fa3bd), 0.0);
        return;
    };

    let saved = s(&vals["texture_pack_dir"]).to_string();
    let src = (app.set_scope.clone(), saved.clone());
    if app.st.mods.dir_src != src {
        app.st.mods.dir_buf = saved;
        app.st.mods.dir_src = src;
    }
    let save_w = smbtn_width(p, "SAVE", 12.0, 14.0);
    let field = Rect::from_min_max(Pos2::new(left, y), Pos2::new(right - save_w - 8.0, y + 36.0));
    let hint = format!("Empty uses \"{}\"", s(&game["texture_pack"]["dir"]));
    let mut buf = std::mem::take(&mut app.st.mods.dir_buf);
    let entered = common::text_field(ui, field, &mut buf, &hint, "mods-dir-input", acc);
    app.st.mods.dir_buf = buf;
    let save = common::smbtn(ui, Rect::from_min_max(Pos2::new(right - save_w, y), Pos2::new(right, y + 36.0)), "SAVE", true, acc, true);
    if entered || save {
        let val = app.st.mods.dir_buf.trim().to_string();
        let game_id = app.set_scope.clone();
        app.sfx(Sfx::Confirm);
        let value = if val.is_empty() { Value::Null } else { Value::from(val) };
        if app.api("game/settings", json!({ "game": game_id, "key": "texture_pack_dir", "value": value })).is_some() {
            app.toast("Saved custom texture pack folder.", false);
        }
    }

    y += 36.0 + 14.0;
    let mut x = left;
    for (label, what) in [("OPEN MODS FOLDER", Some("texture_pack")), ("OPEN SAVES FOLDER", Some("saves")), ("CLEAR SHADER CACHE", None)] {
        let w = smbtn_width(p, label, 12.0, 14.0);
        if common::smbtn(ui, Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, 36.0)), label, false, acc, true) {
            let game_id = app.set_scope.clone();
            app.sfx(Sfx::Confirm);
            match what {
                Some(what) => {
                    app.api("game/open", json!({ "game": game_id, "what": what }));
                }
                None => {
                    if app.api("game/clear-cache", json!({ "game": game_id })).is_some_and(|r| r["ok"] == true) {
                        app.toast("Cleared Vulkan shader cache.", false);
                    }
                }
            }
        }
        x += w + 8.0;
    }
}

/// `.mod-row`: switch, name and description, value on the right. Returns true on click.
#[allow(clippy::too_many_arguments)]
fn mod_row(ui: &mut Ui, p: &Painter, r: Rect, key: &str, on: bool, name: &str, desc: &str, val: &str, enabled: bool, acc: Color32) -> bool {
    let resp = if enabled { hit(ui, r, ("mod", key)) } else { ui.interact(r, ui.scope_id().with(("mod-d", key)), egui::Sense::hover()) };
    if resp.hovered() {
        p.rect_filled(r, 0.0, rgba(255, 255, 255, 0.04));
    }
    p.line_segment([Pos2::new(r.min.x, r.max.y - 0.5), Pos2::new(r.max.x, r.max.y - 0.5)], Stroke::new(1.0, rgba(255, 255, 255, 0.08)));

    let cy = r.center().y;
    let sw = Rect::from_min_size(Pos2::new(r.min.x + 16.0, cy - 12.0), Vec2::new(48.0, 24.0));
    let t = ui.ctx().animate_bool_with_time(ui.scope_id().with(("mod-sw", key)), on, 0.15);
    p.rect_filled(sw, 0.0, rgba(2, 8, 18, 0.85));
    p.rect_stroke(sw, 0.0, Stroke::new(1.0, lerp_color(rgba(255, 255, 255, 0.28), acc, t)), StrokeKind::Inside);
    let knob = Rect::from_min_size(sw.min + Vec2::new(3.0 + 22.0 * t, 3.0), Vec2::new(18.0, 16.0));
    if on {
        draw::glow(p, knob, alpha(acc, t), 10.0, 0.0);
    }
    p.rect_filled(knob, 0.0, lerp_color(hex(0x445a74), acc, t));

    let tx = sw.max.x + 16.0;
    draw::text(p, Pos2::new(tx, r.min.y + 14.0 + 12.5), Align2::LEFT_CENTER, name, Face::Raj700, 19.0, hex(0xeef6ff), 0.0);
    draw::text(p, Pos2::new(tx, r.min.y + 14.0 + 25.0 + 10.5), Align2::LEFT_CENTER, desc, Face::Raj500, 15.0, hex(0x8fa3bd), 0.0);
    draw::text(p, Pos2::new(r.max.x - 16.0 - 0.14 * 13.0, cy), Align2::RIGHT_CENTER, val, Face::Orb700, 13.0, acc, 0.14);
    enabled && resp.clicked()
}

/// `summarizeMods`.
fn summarize_mods(app: &NestApp, t: &Value) -> String {
    let vals = if t["settings"]["values"].is_object() { &t["settings"]["values"] } else { &app.s["unified_settings"] };
    let is_on = |vals: &Value, k: &str| is_on(vals, k) && crate::ini::supports_setting(t, k);
    let mut parts = Vec::new();
    if is_on(vals, "hd_textures") {
        parts.push(format!("HD {}", vals["hd_texture_scale"].as_str().filter(|v| !v.is_empty()).unwrap_or("4x")));
    }
    if is_on(vals, "hd_fonts") {
        parts.push("HD Fonts".into());
    }
    let files = t["texture_pack"]["files"].as_u64().unwrap_or(0);
    if is_on(vals, "texture_pack") && files > 0 {
        parts.push(format!("{files} custom"));
    }
    if parts.is_empty() { "Original assets".into() } else { parts.join(" · ") }
}

/// The `.set-side` column: MOD OVERVIEW and TEXTURE PACK STATUS.
fn side_panels(app: &NestApp, p: &Painter, col: Rect, acc: Color32) {
    let games = playable_titles(app);
    let overview: Vec<(String, String, Color32)> = games
        .iter()
        .map(|g| (format!("{} · {}", s(&g["code"]), s(&g["short_name"])), summarize_mods(app, g), hex(0x5cff9d)))
        .collect();
    let mut seen_dirs = std::collections::HashSet::new();
    let unique_games: Vec<&Value> = games
        .iter()
        .filter(|g| {
            let key = g["install_dir"]
                .as_str()
                .filter(|d| !d.is_empty())
                .unwrap_or_else(|| s(&g["id"]));
            seen_dirs.insert(key.to_string())
        })
        .collect();
    let status: Vec<(String, String, Color32)> = unique_games
        .iter()
        .map(|g| {
            let code = s(&g["code"]);
            let label = if unique_games.iter().filter(|o| s(&o["code"]) == code).count() > 1 {
                format!("{code} · {}", s(&g["short_name"]))
            } else {
                format!("{code} custom files")
            };
            (label, format!("{} files", g["texture_pack"]["files"].as_u64().unwrap_or(0)), hex(0xeaf3ff))
        })
        .collect();
    let mut top = col.min.y;
    for (title, lines) in [("MOD OVERVIEW", &overview), ("TEXTURE PACK STATUS", &status)] {
        let h = 16.0 + H4_H + lines.len() as f32 * LN_H - if lines.is_empty() { 0.0 } else { 1.0 } + 16.0;
        let r = Rect::from_min_size(Pos2::new(col.min.x, top), Vec2::new(col.width(), h));
        common::panel(p, r, acc);
        let (left, right) = (r.min.x + 20.0, r.max.x - 20.0);
        common::panel_h4(p, left, right, r.min.y + 16.0, title, "");
        let mut y = r.min.y + 16.0 + H4_H;
        for (i, (k, v, vc)) in lines.iter().enumerate() {
            let cy = y + LN_H / 2.0 - 0.5;
            draw::text(p, Pos2::new(left, cy), Align2::LEFT_CENTER, k, Face::Raj600, 15.0, hex(0x7f93b0), 0.06);
            draw::text(p, Pos2::new(right - 0.06 * 15.0, cy), Align2::RIGHT_CENTER, v, Face::Raj600, 15.0, *vc, 0.06);
            if i + 1 < lines.len() {
                p.line_segment([Pos2::new(left, y + LN_H - 0.5), Pos2::new(right, y + LN_H - 0.5)], Stroke::new(1.0, rgba(255, 255, 255, 0.06)));
            }
            y += LN_H;
        }
        top += h + 16.0;
    }
}
