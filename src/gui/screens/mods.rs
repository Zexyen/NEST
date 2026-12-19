//! MODS & TEXTURES (`#s-mods`, `renderMods`): built-in enhancement switches, the custom
//! texture pack folder and per-game folder shortcuts, with an overview of every game's mods.

use super::common::{self, acc_of, active_settings_values, hit, lerp_color, playable_titles, s, set_setting_value, setting_locked, smbtn_width};
use crate::gui::audio::Sfx;
use crate::gui::chrome::{self, Hint};
use crate::gui::draw::{self, Btn};
use crate::gui::input::Nav;
use crate::gui::theme::{alpha, hex, rgba, Face};
use crate::gui::{NestApp, Screen, Stage};
use eframe::egui::{self, Align2, Color32, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Ui, Vec2};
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
    background(&p, stage.rect, acc);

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

/// `.subbg` (radial accent glow toward the top right) and `.subgrid` (44px grid).
fn background(p: &Painter, r: Rect, acc: Color32) {
    let (inner, outer) = (lerp_color(hex(0x071528), acc, 0.18), hex(0x030711));
    p.rect_filled(r, 0.0, outer);
    let c = Pos2::new(r.min.x + r.width() * 0.72, r.min.y + r.height() * 0.28);
    let (rx, ry) = (r.width() * 0.8, r.height() * 0.6);
    const RINGS: u32 = 16;
    const SEGS: u32 = 72;
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(c, inner);
    for i in 1..=RINGS {
        let t = i as f32 / RINGS as f32;
        let col = lerp_color(inner, outer, t);
        for j in 0..SEGS {
            let a = j as f32 / SEGS as f32 * std::f32::consts::TAU;
            mesh.colored_vertex(c + Vec2::new(a.cos() * rx, a.sin() * ry) * 0.72 * t, col);
        }
    }
    for j in 0..SEGS {
        let k = (j + 1) % SEGS;
        mesh.add_triangle(0, 1 + j, 1 + k);
        for i in 1..RINGS {
            let (a, b) = (1 + (i - 1) * SEGS, 1 + i * SEGS);
            mesh.add_triangle(a + j, b + j, b + k);
            mesh.add_triangle(a + j, b + k, a + k);
        }
    }
    p.add(Shape::mesh(mesh));

    let line = rgba(63, 180, 255, 0.04);
    let mut y = r.min.y;
    while y < r.max.y {
        p.rect_filled(Rect::from_min_size(Pos2::new(r.min.x, y), Vec2::new(r.width(), 1.0)), 0.0, line);
        y += 44.0;
    }
    let mut x = r.min.x;
    while x < r.max.x {
        p.rect_filled(Rect::from_min_size(Pos2::new(x, r.min.y), Vec2::new(1.0, r.height())), 0.0, line);
        x += 44.0;
    }
}

/// `.panel`: translucent box with an accent-tinted border and an accent corner bracket.
fn panel(p: &Painter, r: Rect, acc: Color32) {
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
fn h4(p: &Painter, left: f32, right: f32, top: f32, title: &str, aside: &str) {
    let (col, cy) = (hex(0x8bb4e2), top + 7.5);
    draw::text(p, Pos2::new(left, cy), Align2::LEFT_CENTER, title, Face::Orb700, 12.0, col, 0.26);
    if !aside.is_empty() {
        draw::text(p, Pos2::new(right - 0.26 * 12.0, cy), Align2::RIGHT_CENTER, &aside.to_uppercase(), Face::Orb700, 12.0, col, 0.26);
    }
}

fn is_on(vals: &Value, key: &str) -> bool {
    vals[key].as_str().unwrap_or("on").eq_ignore_ascii_case("on")
}

fn main_panel(app: &mut NestApp, ui: &mut Ui, p: &Painter, r: Rect, acc: Color32) {
    panel(p, r, acc);
    let vals = active_settings_values(app);
    let locked = setting_locked(app);
    let game = (app.set_scope != "unified").then(|| app.title_by_id(&app.set_scope).cloned()).flatten();
    let hd_on = is_on(&vals, "hd_textures");
    let hd_scale = vals["hd_texture_scale"].as_str().filter(|v| !v.is_empty()).unwrap_or("4x").to_string();
    let on_off = |k: &str| if is_on(&vals, k) { "ON" } else { "OFF" };

    let (left, right) = (r.min.x + 20.0, r.max.x - 20.0);
    let mut y = r.min.y + 16.0;
    let aside = game.as_ref().map_or("APPLIES TO ALL GAMES".to_string(), |g| s(&g["name"]).to_string());
    h4(p, left, right, y, "BUILT-IN ENHANCEMENTS", &aside);
    y += H4_H;
    let rows = [
        ("hd_textures", hd_on, "HD Texture Pack (Built-in)", "Neural/edge-aware GPU upscaling with mipmaps and 16× anisotropic filtering. Press Tab in-game to compare.", on_off("hd_textures").to_string(), !locked),
        ("hd_texture_scale", hd_scale == "4x", "HD Texture Upscale Factor", "4× gives sharpest armor and HUD detail; 2× uses less VRAM.", hd_scale.to_uppercase(), !locked && hd_on),
        ("hd_fonts", is_on(&vals, "hd_fonts"), "HD UI Fonts", "Replaces low-resolution PS2 menu, dialogue, and HUD fonts with custom HD typography.", on_off("hd_fonts").to_string(), !locked),
    ];
    let mut clicked = None;
    for (key, on, name, desc, val, enabled) in &rows {
        if mod_row(ui, p, Rect::from_min_max(Pos2::new(left, y), Pos2::new(right, y + ROW_H)), key, *on, name, desc, val, *enabled, acc) {
            clicked = Some(*key);
        }
        y += ROW_H;
    }
    y += 20.0;
    h4(p, left, right, y, "CUSTOM TEXTURE PACK", "PCSX2 PNG / DDS");
    y += H4_H;
    let tp_on = is_on(&vals, "texture_pack");
    let tp_rect = Rect::from_min_max(Pos2::new(left, y), Pos2::new(right, y + ROW_H));
    if mod_row(ui, p, tp_rect, "texture_pack", tp_on, "Use Custom Texture Pack", "Loads replacement PNG/DDS files on top of built-in HD textures.", on_off("texture_pack"), !locked, acc) {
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
    let entered = common::text_field(ui, field, &mut buf, &hint, "mods-dir-input");
    app.st.mods.dir_buf = buf;
    let save = smbtn(ui, Rect::from_min_max(Pos2::new(right - save_w, y), Pos2::new(right, y + 36.0)), "SAVE", true, acc);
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
        if smbtn(ui, Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, 36.0)), label, false, acc) {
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

/// `.smbtn`. common::smbtn paints the translucent idle fill opaque, so this keeps the CSS alphas.
fn smbtn(ui: &mut Ui, rect: Rect, label: &str, accent: bool, acc: Color32) -> bool {
    let r = hit(ui, rect, ("smbtn", label));
    let (bg, border, col) = if accent {
        (acc, acc, hex(0x02050c))
    } else if r.hovered() {
        (alpha(acc, 0.28), acc, Color32::WHITE)
    } else {
        (rgba(255, 255, 255, 0.07), rgba(255, 255, 255, 0.18), hex(0xdce8f8))
    };
    let p = ui.painter();
    p.rect_filled(rect, 0.0, bg);
    p.rect_stroke(rect, 0.0, Stroke::new(1.0, border), StrokeKind::Inside);
    draw::text(p, rect.center(), Align2::CENTER_CENTER, label, Face::Orb700, 12.0, col, 0.14);
    r.clicked()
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
    let status: Vec<(String, String, Color32)> = games
        .iter()
        .map(|g| (format!("{} custom files", s(&g["code"])), format!("{} files", g["texture_pack"]["files"].as_u64().unwrap_or(0)), hex(0xeaf3ff)))
        .collect();
    let mut top = col.min.y;
    for (title, lines) in [("MOD OVERVIEW", &overview), ("TEXTURE PACK STATUS", &status)] {
        let h = 16.0 + H4_H + lines.len() as f32 * LN_H - if lines.is_empty() { 0.0 } else { 1.0 } + 16.0;
        let r = Rect::from_min_size(Pos2::new(col.min.x, top), Vec2::new(col.width(), h));
        panel(p, r, acc);
        let (left, right) = (r.min.x + 20.0, r.max.x - 20.0);
        h4(p, left, right, r.min.y + 16.0, title, "");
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
