//! 5. Unified settings (`#s-settings`): scope bar, tab strip, setting rows with footer, and
//! the side column with the setting inspector and the shared disc folder card.

use super::common::{self, s};
use crate::gui::audio::Sfx;
use crate::gui::chrome::{self, Hint};
use crate::gui::draw::{self, Btn};
use crate::gui::input::Nav;
use crate::gui::theme::{self, alpha, font, hex, rgba, Face};
use crate::gui::{NestApp, Screen, Stage};
use eframe::egui::{self, epaint::Mesh, text::LayoutJob, Align2, Color32, Event, Key, Painter, Pos2, Rect, Shape, Stroke, TextFormat, Ui, UiBuilder, Vec2};
use serde_json::{json, Value};
use std::time::Instant;

const ROW_H: f32 = 50.0;

pub struct State {
    /// Scroll offset of the row list (`.srows`).
    scroll: f32,
    /// (scope, tab, row) last scrolled into view, so the wheel can scroll freely in between.
    shown: (String, usize, usize),
    /// `#set-path-input`: buffer plus the (key, value) it was loaded from.
    path_buf: String,
    path_src: (String, String),
    /// `#set-discfolder`: buffer plus the `S.disc_folder` it was loaded from.
    folder_buf: String,
    folder_src: String,
    /// Start of the `.press` blink.
    blink: Instant,
}

impl Default for State {
    fn default() -> Self {
        Self {
            scroll: 0.0,
            shown: (String::new(), usize::MAX, usize::MAX),
            path_buf: String::new(),
            path_src: (String::new(), String::new()),
            folder_buf: String::new(),
            folder_src: String::new(),
            blink: Instant::now(),
        }
    }
}

// ---------------------------------------------------------------- data helpers

fn tabs(app: &NestApp) -> Vec<Value> {
    app.s["catalog"]["tabs"].as_array().cloned().unwrap_or_default()
}

/// `visibleSettingsRows`.
fn visible_rows(app: &NestApp) -> Vec<Value> {
    let Some(tab) = app.s["catalog"]["tabs"].get(app.set_tab) else { return Vec::new() };
    let unified = app.set_scope == "unified";
    let game = if unified { None } else { app.title_by_id(&app.set_scope) };
    tab["rows"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter(|r| {
                    !(r["screen"].as_str().is_some_and(|v| !v.is_empty())
                        || (unified && r["per_game_only"] == true)
                        || r["games"].as_array().is_some_and(|gs| !game.is_some_and(|g| gs.contains(&g["id"]))))
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// `key in vals ? vals[key] : r.default`.
fn raw_value(vals: &Value, r: &Value) -> Value {
    vals.get(s(&r["key"])).unwrap_or(&r["default"]).clone()
}

fn value_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// `rowDisplayValue`.
fn display_value(r: &Value, vals: &Value) -> String {
    let raw = raw_value(vals, r);
    match r["kind"].as_str() {
        Some("choice") => r["values"]
            .as_array()
            .and_then(|vs| vs.iter().position(|v| *v == raw))
            .and_then(|i| r["labels"][i].as_str())
            .map(String::from)
            .unwrap_or_else(|| value_str(&raw)),
        Some("slider") => format!("{}{}", value_str(&raw), s(&r["unit"])),
        _ => Some(value_str(&raw)).filter(|v| !v.is_empty()).unwrap_or_else(|| "(Auto)".into()),
    }
}

fn summary_value(app: &NestApp, key: &str, vals: &Value) -> String {
    common::find_setting_row(app, key).map(|r| display_value(&r, vals)).unwrap_or_default()
}

fn start_binding(app: &mut NestApp, key: &str) {
    app.binding_key = Some(key.to_string());
    app.st.settings.blink = Instant::now();
    app.sfx(Sfx::Confirm);
}

fn switch_tab(app: &mut NestApp, tab: usize) {
    app.set_tab = tab;
    app.set_row = 0;
    app.sfx(Sfx::Tab);
}

// ---------------------------------------------------------------- actions

/// `reset-row`.
fn reset_row(app: &mut NestApp) {
    let Some(r) = visible_rows(app).get(app.set_row).cloned() else { return };
    app.sfx(Sfx::Confirm);
    let locked = common::setting_locked(app);
    common::set_setting_value(app, s(&r["key"]), None);
    // When locked, keep set_setting_value's "close the game" toast visible.
    if !locked {
            app.toast(&format!("Reset {} to default.", s(&r["label"])), false);
    }
}

/// `reset-tab`.
fn reset_tab(app: &mut NestApp) {
    let Some(tab) = tabs(app).get(app.set_tab).cloned() else { return };
    app.sfx(Sfx::Confirm);
    let body = if app.set_scope == "unified" {
        ("settings/unified/defaults", json!({ "tab": tab["id"] }))
    } else {
        ("game/settings/defaults", json!({ "game": app.set_scope, "tab": tab["id"] }))
    };
    if app.api(body.0, body.1).is_some() {
        app.toast(&format!("{} settings reset to defaults.", s(&tab["title"])), false);
    }
}

/// `save-path-row`.
fn save_path_row(app: &mut NestApp, key: &str) {
    let v = app.st.settings.path_buf.trim().to_string();
    app.sfx(Sfx::Confirm);
    common::set_setting_value(app, key, Some(v.as_str()).filter(|v| !v.is_empty()));
    app.toast("Saved folder path.", false);
}

/// `discfolder-browse`: pick a folder with the dialog, then scan it.
fn browse_folder(app: &mut NestApp) {
    app.sfx(Sfx::Confirm);
    app.api_bg("disc-folder/browse", json!({}), |app, j| {
        if let Some(p) = j["path"].as_str().filter(|p| !p.is_empty()) {
            common::scan_disc_folder(app, p);
        }
    });
}

/// `discfolder-scan`.
fn scan_folder(app: &mut NestApp) {
    let p = app.st.settings.folder_buf.trim().to_string();
    if p.is_empty() {
        app.sfx(Sfx::Denied);
        app.toast("Choose a Disc Folder first.", true);
        return;
    }
    app.sfx(Sfx::Confirm);
    common::scan_disc_folder(app, &p);
}

// ---------------------------------------------------------------- painting helpers

/// `.subbg` + `.subgrid`: accent-tinted radial glow over navy, with a faint 44px grid.
fn background(p: &Painter, stage: &Stage, acc: Color32) {
    let r = stage.rect;
    let outer = hex(0x030711);
    p.rect_filled(r, 0.0, outer);
    let inner = common::lerp_color(hex(0x071528), acc, 0.18);
    let c = stage.at(stage.w * 0.72, stage.h * 0.28);
    let (rx, ry) = (stage.w * 0.8, stage.h * 0.6);
    const RINGS: usize = 24;
    const SEGS: usize = 72;
    let mut mesh = Mesh::default();
    mesh.colored_vertex(c, inner);
    for ring in 1..=RINGS {
        let t = ring as f32 / RINGS as f32;
        let col = common::lerp_color(inner, outer, t);
        for k in 0..SEGS {
            let a = k as f32 / SEGS as f32 * std::f32::consts::TAU;
            mesh.colored_vertex(c + Vec2::new(a.cos() * rx * 0.72 * t, a.sin() * ry * 0.72 * t), col);
        }
    }
    let seg = SEGS as u32;
    for k in 0..seg {
        mesh.add_triangle(0, 1 + k, 1 + (k + 1) % seg);
    }
    for ring in 1..RINGS as u32 {
        let (a0, b0) = (1 + (ring - 1) * seg, 1 + ring * seg);
        for k in 0..seg {
            let k1 = (k + 1) % seg;
            mesh.add_triangle(a0 + k, b0 + k, b0 + k1);
            mesh.add_triangle(a0 + k, b0 + k1, a0 + k1);
        }
    }
    p.add(Shape::mesh(mesh));
    let line = rgba(63, 180, 255, 0.04);
    let mut x = 0.0;
    while x < stage.w {
        p.rect_filled(stage.r(x, 0.0, 1.0, stage.h), 0.0, line);
        x += 44.0;
    }
    let mut y = 0.0;
    while y < stage.h {
        p.rect_filled(stage.r(0.0, y, stage.w, 1.0), 0.0, line);
        y += 44.0;
    }
}

/// `.panel`: translucent navy box, accent-tinted border and the top-left corner bracket.
fn panel(p: &Painter, rect: Rect, acc: Color32) {
    p.rect_filled(rect, 0.0, rgba(6, 14, 28, 0.76));
    // color-mix(in srgb, acc 28%, rgba(255,255,255,.1)), premultiplied like CSS.
    let a = 0.28 + 0.72 * 0.1;
    let mix = |c: u8| ((c as f32 * 0.28 + 255.0 * 0.072) / a).round() as u8;
    let border = Color32::from_rgba_unmultiplied(mix(acc.r()), mix(acc.g()), mix(acc.b()), (a * 255.0) as u8);
    p.rect_stroke(rect, 0.0, Stroke::new(1.0, border), egui::StrokeKind::Inside);
    p.rect_filled(Rect::from_min_size(rect.min - Vec2::splat(1.0), Vec2::new(16.0, 2.0)), 0.0, acc);
    p.rect_filled(Rect::from_min_size(rect.min - Vec2::splat(1.0), Vec2::new(2.0, 16.0)), 0.0, acc);
}

/// `.panel h4`: label on the left, `<span>` on the right. `y` is the line's top.
fn h4(p: &Painter, left: f32, right: f32, y: f32, label: &str, side: &str) {
    let cy = y + 7.5;
    let col = hex(0x8bb4e2);
    draw::text(p, Pos2::new(left, cy), Align2::LEFT_CENTER, label, Face::Orb700, 12.0, col, 0.26);
    draw::text(p, Pos2::new(right, cy), Align2::RIGHT_CENTER, &side.to_uppercase(), Face::Orb700, 12.0, col, 0.26);
}

/// Wrapped text with a CSS `line-height` (`lh` × size).
fn para(p: &Painter, text: &str, face: Face, size: f32, lh: f32, color: Color32, width: f32) -> std::sync::Arc<egui::Galley> {
    let mut job = LayoutJob::default();
    job.append(text, 0.0, TextFormat { font_id: font(face, size), color, line_height: Some(size * lh), ..Default::default() });
    job.wrap.max_width = width;
    p.layout_job(job)
}

/// Single-line text cut to `max_w` with an ellipsis (`text-overflow: ellipsis`).
fn ellipsize(p: &Painter, text: &str, face: Face, size: f32, spacing: f32, max_w: f32) -> String {
    if draw::text_width(p, text, face, size, spacing) <= max_w {
        return text.to_string();
    }
    let mut out: String = text.chars().collect();
    while !out.is_empty() {
        out.pop();
        let cand = format!("{}…", out.trim_end());
        if draw::text_width(p, &cand, face, size, spacing) <= max_w {
            return cand;
        }
    }
    "…".into()
}

/// `.smbtn`. Local stand-in for `common::smbtn`, whose `alpha(bg, o)` turns the translucent
/// idle fill opaque white.
fn smbtn(ui: &mut Ui, rect: Rect, label: &str, accent: bool, acc: Color32, enabled: bool) -> bool {
    let r = if enabled { common::hit(ui, rect, ("set-smbtn", label)) } else { ui.interact(rect, ui.scope_id().with(("set-smbtn-d", label)), egui::Sense::hover()) };
    let o = if enabled { 1.0 } else { 0.4 };
    let (bg, border, col) = if accent {
        (acc, acc, hex(0x02050c))
    } else if enabled && r.hovered() {
        (alpha(acc, 0.28), acc, Color32::WHITE)
    } else {
        (rgba(255, 255, 255, 0.07), rgba(255, 255, 255, 0.18), hex(0xdce8f8))
    };
    let fade = |c: Color32| c.gamma_multiply(o);
    let p = ui.painter();
    p.rect_filled(rect, 0.0, fade(bg));
    p.rect_stroke(rect, 0.0, Stroke::new(1.0, fade(border)), egui::StrokeKind::Inside);
    draw::text(p, rect.center(), Align2::CENTER_CENTER, label, Face::Orb700, 12.0, fade(col), 0.14);
    enabled && r.clicked()
}

// ---------------------------------------------------------------- screen

pub fn show(app: &mut NestApp, ui: &mut Ui, stage: &Stage) {
    let acc = common::acc_of(&common::scope_title(app));
    let p = ui.painter().clone();
    background(&p, stage, acc);
    chrome::topbar(app, ui, stage, acc);
    common::scope_bar(app, ui, stage, acc);

    let ntabs = tabs(app).len();
    app.set_tab = app.set_tab.min(ntabs.saturating_sub(1));
    let rows = visible_rows(app);
    app.set_row = app.set_row.min(rows.len().saturating_sub(1));

    let body = Rect::from_min_max(stage.at(stage.pad_x, 160.0), stage.at(stage.w - stage.pad_x, stage.h - 72.0));
    let side_w = (body.width() * 0.26).clamp(410.0, 520.0);
    let main = Rect::from_min_max(body.min, Pos2::new(body.right() - side_w - 24.0, body.bottom()));
    let side = Rect::from_min_max(Pos2::new(body.right() - side_w, body.top()), body.max);
    main_panel(app, ui, main, acc, &rows);
    side_column(app, ui, side, acc, rows.get(app.set_row));

    let hints = [
        Hint::new(Btn::Lb, "Switch Tab").with(Btn::Rb).passive(),
        Hint::new(Btn::Del, "Default"),
        Hint::new(Btn::Menu, "Menu"),
        Hint::new(Btn::B, "Collection").right(),
    ];
    match chrome::hints(app, ui, stage, &hints) {
        Some(1) => reset_row(app),
        Some(2) => chrome::open_top_menu(app),
        Some(3) => app.go(Screen::Coll),
        _ => {}
    }
    if app.binding_key.is_some() {
        ui.ctx().request_repaint();
    }
}

/// `.set-main`: tab strip, rows and footer.
fn main_panel(app: &mut NestApp, ui: &mut Ui, rect: Rect, acc: Color32, rows: &[Value]) {
    let p = ui.painter().clone();
    panel(&p, rect, acc);
    let inner = rect.shrink2(Vec2::new(21.0, 17.0));
    let locked = common::setting_locked(app);
    let vals = common::active_settings_values(app);

    // Tab strip (`.stabs`).
    let mut x = inner.left();
    let mut picked = None;
    for (i, t) in tabs(app).iter().enumerate() {
        let label = s(&t["title"]);
        let w = draw::text_width(&p, label, Face::Orb700, 13.0, 0.14) + 38.0;
        let r = Rect::from_min_size(Pos2::new(x, inner.top()), Vec2::new(w, 34.0));
        let resp = common::hit(ui, r, ("stab", i));
        if resp.clicked() {
            picked = Some(i);
        }
        let hov = resp.hovered();
        let on = i == app.set_tab;
        let (bg, border, col) = if on {
            (acc, acc, hex(0x02050c))
        } else if hov {
            (rgba(6, 14, 28, 0.65), rgba(255, 255, 255, 0.3), Color32::WHITE)
        } else {
            (rgba(6, 14, 28, 0.65), rgba(255, 255, 255, 0.14), theme::DIM)
        };
        draw::poly(&p, draw::parallelogram(r, 10.0), bg, Stroke::new(1.0, border));
        draw::text(&p, r.center(), Align2::CENTER_CENTER, label, Face::Orb700, 13.0, col, 0.14);
        x += w + 8.0;
    }
    if let Some(i) = picked {
        app.binding_key = None;
        switch_tab(app, i);
    }

    // Footer (`.set-foot`).
    let foot_top = inner.bottom() - 46.0;
    p.line_segment([Pos2::new(inner.left(), foot_top), Pos2::new(inner.right(), foot_top)], Stroke::new(1.0, rgba(255, 255, 255, 0.08)));
    let fy = inner.bottom() - 18.0;
    let note = if app.set_scope == "unified" {
        "Changes automatically sync to all games using Unified Settings."
    } else if locked {
        "Game is running — settings are locked."
    } else {
        "Editing per-game pc_settings.ini directly."
    };
    draw::text(&p, Pos2::new(inner.left(), fy), Align2::LEFT_CENTER, note, Face::Raj600, 14.0, theme::DIM, 0.08);
    let tab_w = common::smbtn_width(&p, "RESET TAB", 12.0, 14.0);
    let tab_r = Rect::from_min_size(Pos2::new(inner.right() - tab_w, fy - 18.0), Vec2::new(tab_w, 36.0));
    if smbtn(ui, tab_r, "RESET TAB", false, acc, !locked) {
        reset_tab(app);
    }
    let cur_key = rows.get(app.set_row).map(|r| s(&r["key"]).to_string());
    if cur_key.as_ref().is_some_and(|k| vals.get(k).is_some()) {
        let w = common::smbtn_width(&p, "RESET ITEM", 12.0, 14.0);
        let r = Rect::from_min_size(Pos2::new(tab_r.left() - 10.0 - w, tab_r.top()), Vec2::new(w, 36.0));
        if smbtn(ui, r, "RESET ITEM", false, acc, true) {
            reset_row(app);
        }
    }

    // Rows (`.srows`).
    let list = Rect::from_min_max(Pos2::new(inner.left(), inner.top() + 34.0 + 14.0), Pos2::new(inner.right(), foot_top - 12.0));
    let st = &mut app.st.settings;
    let max_scroll = (rows.len() as f32 * ROW_H - list.height()).max(0.0);
    let sel = (app.set_scope.clone(), app.set_tab, app.set_row);
    if st.shown != sel {
        let top = app.set_row as f32 * ROW_H;
        st.scroll = st.scroll.min(top).max(top + ROW_H - list.height());
        st.shown = sel;
    }
    if ui.rect_contains_pointer(list) {
        st.scroll -= ui.input(|i| i.smooth_scroll_delta.y);
    }
    st.scroll = st.scroll.clamp(0.0, max_scroll);
    let scroll = st.scroll;
    let mut rui = ui.new_child(UiBuilder::new().id_salt("set-rows").max_rect(list));
    rui.set_clip_rect(list.intersect(ui.clip_rect()));
    let rp = rui.painter().clone();
    if max_scroll > 0.0 {
        let h = list.height() * list.height() / (list.height() + max_scroll);
        let y = list.top() + (list.height() - h) * scroll / max_scroll;
        rp.rect_filled(Rect::from_min_size(Pos2::new(list.right() - 4.0, y), Vec2::new(4.0, h)), 2.0, acc);
    }
    let mut row_click = None;
    let mut step = None;
    for (i, r) in rows.iter().enumerate() {
        let rect = Rect::from_min_size(Pos2::new(list.left(), list.top() + i as f32 * ROW_H - scroll), Vec2::new(list.width() - 6.0, ROW_H));
        if !rect.intersects(list) {
            continue;
        }
        let key = s(&r["key"]);
        let is_sel = i == app.set_row;
        let o = if locked { 0.5 } else { 1.0 };
        let resp = rui.interact(rect, rui.scope_id().with(("srow", i)), egui::Sense::click());
        if resp.hovered() && !locked {
            rui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if resp.clicked() {
            row_click = Some(i);
        }
        if is_sel {
            draw::gradient(&rp, rect, false, &[(0.0, alpha(acc, 0.28 * o)), (1.0, rgba(255, 255, 255, 0.02 * o))]);
            rp.rect_filled(Rect::from_min_size(rect.min, Vec2::new(3.0, ROW_H)), 0.0, alpha(acc, o));
        } else if resp.hovered() {
            rp.rect_filled(rect, 0.0, rgba(255, 255, 255, 0.04 * o));
        }
        rp.rect_filled(Rect::from_min_max(Pos2::new(rect.left(), rect.bottom() - 1.0), rect.max), 0.0, rgba(255, 255, 255, 0.08 * o));
        let cy = rect.center().y;
        let lx = rect.left() + 16.0 + if is_sel { 3.0 } else { 0.0 };
        let lbl = draw::text(&rp, Pos2::new(lx, cy), Align2::LEFT_CENTER, s(&r["label"]), Face::Raj600, 18.0, alpha(if is_sel { Color32::WHITE } else { hex(0xcfe2f6) }, o), 0.06);
        let raw = raw_value(&vals, r);
        if vals.get(key).is_some_and(|v| *v != r["default"]) {
            let c = Pos2::new(lbl.right() + 18.0 * 0.06 + 10.0 + 3.5, cy);
            rp.circle_filled(c, 7.5, alpha(theme::AMBER, 0.12 * o));
            rp.circle_filled(c, 5.5, alpha(theme::AMBER, 0.2 * o));
            rp.circle_filled(c, 3.5, alpha(theme::AMBER, o));
        }

        let right = rect.right() - 16.0;
        let white = alpha(Color32::WHITE, o);
        let vtext = |x: f32, a: Align2, t: &str, c: Color32| draw::text(&rp, Pos2::new(x, cy), a, t, Face::Orb700, 14.0, c, 0.1);
        let vw = |t: &str| draw::text_width(&rp, t, Face::Orb700, 14.0, 0.1);
        let arr_w = draw::text_width(&rp, "◀", Face::Orb700, 15.0, 0.0) + 20.0;
        let mut arrow = |x: f32, d: i32| {
            let ar = Rect::from_min_size(Pos2::new(x, cy - 15.0), Vec2::new(arr_w, 30.0));
            let h = common::hit(&mut rui, ar, ("arr", i, d));
            let op = if is_sel || h.hovered() { 1.0 } else { 0.45 };
            draw::text(&rp, ar.center(), Align2::CENTER_CENTER, if d < 0 { "◀" } else { "▶" }, Face::Orb700, 15.0, alpha(theme::AMBER, op * o), 0.0);
            if h.clicked() {
                step = Some((key.to_string(), d));
            }
        };
        match r["kind"].as_str() {
            Some("choice") => {
                let label = display_value(r, &vals);
                let w = (2.0 * arr_w + 24.0 + vw(&label)).max(270.0);
                let left = right - w;
                arrow(left, -1);
                vtext(left + w / 2.0, Align2::CENTER_CENTER, &label, white);
                arrow(right - arr_w, 1);
            }
            Some("slider") => {
                let label = display_value(r, &vals);
                let tw = vw(&label).max(78.0);
                let content = 2.0 * arr_w + 120.0 + tw;
                let gap = ((270.0 - content) / 3.0).max(12.0);
                let left = right - (content + 3.0 * gap);
                arrow(left, -1);
                let bar = Rect::from_min_size(Pos2::new(left + arr_w + gap, cy - 5.0), Vec2::new(120.0, 10.0));
                rp.rect_filled(bar, 0.0, rgba(2, 8, 18, 0.8 * o));
                rp.rect_stroke(bar, 0.0, Stroke::new(1.0, rgba(255, 255, 255, 0.25 * o)), egui::StrokeKind::Inside);
                let num = |v: &Value| v.as_f64().or_else(|| v.as_str().and_then(|x| x.parse().ok())).unwrap_or(0.0);
                let (min, max) = (num(&r["min"]), num(&r["max"]));
                let pct = if max > min { ((num(&raw) - min) / (max - min)).clamp(0.0, 1.0) as f32 } else { 0.0 };
                let fill = Rect::from_min_size(bar.min + Vec2::splat(1.0), Vec2::new(118.0 * pct, 8.0));
                rp.rect_filled(fill, 0.0, alpha(acc, o));
                vtext(bar.right() + gap + tw, Align2::RIGHT_CENTER, &label, white);
                arrow(right - arr_w, 1);
            }
            Some("key") => {
                if app.binding_key.as_deref() == Some(key) {
                    let t = (app.st.settings.blink.elapsed().as_secs_f32() / 0.8).fract();
                    let k = 1.0 - 0.72 * (1.0 - (t * 2.0 - 1.0).abs());
                    vtext(right, Align2::RIGHT_CENTER, "PRESS A KEY (ESC CANCEL)", alpha(theme::AMBER, k * o));
                } else {
                    vtext(right, Align2::RIGHT_CENTER, &value_str(&raw), white);
                }
            }
            Some("path") => {
                let v = Some(value_str(&raw)).filter(|v| !v.is_empty()).unwrap_or_else(|| "Auto (NEST Phobos memcard)".into());
                vtext(right, Align2::RIGHT_CENTER, &ellipsize(&rp, &v, Face::Orb700, 14.0, 0.1, 260.0), white);
            }
            _ => {}
        }
    }

    if let Some((key, d)) = step {
        common::step_setting(app, &key, d);
    } else if let Some(i) = row_click {
        app.set_row = i;
        let r = &rows[i];
        match r["kind"].as_str() {
            Some("key") if !locked => start_binding(app, s(&r["key"])),
            Some("choice") if !locked => common::step_setting(app, s(&r["key"]), 1),
            _ => app.sfx(Sfx::Move),
        }
    }
}

/// `.set-side`: setting inspector and shared disc folder card.
fn side_column(app: &mut NestApp, ui: &mut Ui, rect: Rect, acc: Color32, cur: Option<&Value>) {
    let p = ui.painter().clone();
    let vals = common::active_settings_values(app);
    let inner_w = rect.width() - 42.0;
    let left = rect.left() + 21.0;
    let right = rect.right() - 21.0;

    // Setting inspector.
    let body = para(&p, cur.map_or("", |r| s(&r["help"])), Face::Raj500, 16.0, 1.45, hex(0xb4c7de), inner_w);
    let is_path = cur.is_some_and(|r| r["kind"] == "path");
    let h = 17.0 + 15.0 + 10.0 + 25.0 + 8.0 + body.size().y.max(72.0) + if is_path { 48.0 } else { 0.0 } + 12.0 + 124.0 + 17.0;
    let r1 = Rect::from_min_size(rect.min, Vec2::new(rect.width(), h));
    panel(&p, r1, acc);
    let mut y = r1.top() + 17.0;
    let tab_title = tabs(app).get(app.set_tab).map(|t| s(&t["title"]).to_string()).unwrap_or_default();
    h4(&p, left, right, y, "SETTING INSPECTOR", &tab_title);
    y += 25.0;
    if let Some(r) = cur {
        draw::text(&p, Pos2::new(left, y + 12.5), Align2::LEFT_CENTER, &s(&r["label"]).to_uppercase(), Face::Orb900, 20.0, Color32::WHITE, 0.06);
    }
    y += 33.0;
    let body_h = body.size().y.max(72.0);
    p.galley(Pos2::new(left, y), body, Color32::WHITE);
    y += body_h;
    if let Some(r) = cur.filter(|_| is_path) {
        let key = s(&r["key"]).to_string();
        let src = (key.clone(), value_str(vals.get(&key).unwrap_or(&Value::Null)));
        let st = &mut app.st.settings;
        if st.path_src != src {
            st.path_buf = src.1.clone();
            st.path_src = src;
        }
        y += 12.0;
        let save_w = common::smbtn_width(&p, "SAVE", 12.0, 14.0);
        let field = Rect::from_min_size(Pos2::new(left, y), Vec2::new(inner_w - save_w - 8.0, 36.0));
        common::text_field(ui, field, &mut app.st.settings.path_buf, "Leave empty for automatic detection", "set-path-input");
        if smbtn(ui, Rect::from_min_size(Pos2::new(right - save_w, y), Vec2::new(save_w, 36.0)), "SAVE", true, acc, true) {
            save_path_row(app, &key);
        }
        y += 36.0;
    }
    y += 12.0;
    let aspect = vals["aspect"].as_str().filter(|v| !v.is_empty()).unwrap_or("4:3");
    let hdr = if vals["hdr"].as_str().unwrap_or("off") == "on" { " · HDR" } else { " · SDR" };
    let boxes = [
        ("RESOLUTION", summary_value(app, "resolution", &vals)),
        ("FRAME RATE", summary_value(app, "frame_rate", &vals)),
        ("ASPECT / HDR", format!("{aspect}{hdr}")),
        ("CONTROLS", summary_value(app, "controller_layout", &vals)),
    ];
    let bw = (inner_w - 10.0) / 2.0;
    for (i, (label, value)) in boxes.iter().enumerate() {
        let b = Rect::from_min_size(Pos2::new(left + (i % 2) as f32 * (bw + 10.0), y + (i / 2) as f32 * 67.0), Vec2::new(bw, 57.0));
        p.rect_filled(b, 0.0, rgba(2, 8, 18, 0.65));
        p.rect_stroke(b, 0.0, Stroke::new(1.0, rgba(255, 255, 255, 0.1)), egui::StrokeKind::Inside);
        draw::text(&p, Pos2::new(b.left() + 12.0, b.top() + 17.0), Align2::LEFT_CENTER, label, Face::Orb700, 10.0, hex(0x7f93b0), 0.18);
        draw::text(&p, Pos2::new(b.left() + 12.0, b.top() + 36.0), Align2::LEFT_CENTER, value, Face::Raj700, 17.0, Color32::WHITE, 0.06);
    }

    // Shared disc folder.
    let blurb = para(&p, "Point NEST at your folder of Armored Core disc dumps to verify and assign them automatically.", Face::Raj500, 15.0, 1.4, hex(0xc4d2e4), inner_w);
    let msg = app.s["scan"]["message"].as_str().filter(|m| !m.is_empty()).map(String::from);
    let h2 = 17.0 + 15.0 + 10.0 + blurb.size().y + 10.0 + 36.0 + if msg.is_some() { 27.0 } else { 0.0 } + 17.0;
    let r2 = Rect::from_min_size(Pos2::new(rect.left(), r1.bottom() + 16.0), Vec2::new(rect.width(), h2));
    panel(&p, r2, acc);
    let mut y = r2.top() + 17.0;
    let sum = &app.s["summary"];
    let verified = format!("{}/{} VERIFIED", value_str(&sum["discs_verified"]), value_str(&sum["total_titles"]));
    h4(&p, left, right, y, "SHARED DISC FOLDER", &verified);
    y += 25.0;
    let bh = blurb.size().y;
    p.galley(Pos2::new(left, y), blurb, Color32::WHITE);
    y += bh + 10.0;
    let folder = s(&app.s["disc_folder"]).to_string();
    let st = &mut app.st.settings;
    if st.folder_src != folder {
        st.folder_buf = folder.clone();
        st.folder_src = folder;
    }
    let scan_w = common::smbtn_width(&p, "SCAN", 12.0, 14.0);
    let browse_w = common::smbtn_width(&p, "BROWSE", 12.0, 14.0);
    let field = Rect::from_min_size(Pos2::new(left, y), Vec2::new(inner_w - scan_w - browse_w - 16.0, 36.0));
    if common::text_field(ui, field, &mut app.st.settings.folder_buf, "e.g. ~/Documents/Games", "set-discfolder") {
        scan_folder(app);
    }
    if smbtn(ui, Rect::from_min_size(Pos2::new(field.right() + 8.0, y), Vec2::new(browse_w, 36.0)), "BROWSE", false, acc, true) {
        browse_folder(app);
    }
    if smbtn(ui, Rect::from_min_size(Pos2::new(right - scan_w, y), Vec2::new(scan_w, 36.0)), "SCAN", true, acc, true) {
        scan_folder(app);
    }
    if let Some(m) = msg {
        let g = para(&p, &m, Face::Raj600, 14.0, 1.35, theme::OK, inner_w);
        p.galley(Pos2::new(left, y + 44.0), g, Color32::WHITE);
    }
}

// ---------------------------------------------------------------- input

pub fn nav(app: &mut NestApp, a: Nav) {
    let rows = visible_rows(app);
    let n = rows.len();
    let cur = rows.get(app.set_row);
    let ntabs = tabs(app).len();
    match a {
        Nav::Back => app.go(Screen::Coll),
        Nav::Up | Nav::Down if n > 0 => {
            app.set_row = (app.set_row.min(n - 1) + if a == Nav::Down { 1 } else { n - 1 }) % n;
            app.sfx(Sfx::Move);
        }
        Nav::Left | Nav::Right => {
            if let Some(r) = cur {
                common::step_setting(app, s(&r["key"]), if a == Nav::Right { 1 } else { -1 });
            }
        }
        Nav::Select => {
            if let Some(r) = cur {
                if r["kind"] == "key" && !common::setting_locked(app) {
                    start_binding(app, s(&r["key"]));
                } else {
                    common::step_setting(app, s(&r["key"]), 1);
                }
            }
        }
        Nav::Lb | Nav::Rb if ntabs > 0 => switch_tab(app, (app.set_tab + if a == Nav::Rb { 1 } else { ntabs - 1 }) % ntabs),
        Nav::Secondary => {
            if let Some(r) = cur {
                common::set_setting_value(app, s(&r["key"]), None);
                app.sfx(Sfx::Confirm);
            }
        }
        _ => {}
    }
}

/// The old `KeyboardEvent.code` for an egui key (`physical_key` when known, so modifiers keep
/// their left/right side and letters their position).
fn js_code(k: Key) -> String {
    let name = k.name();
    match k {
        Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight => format!("Arrow{name}"),
        Key::Equals => "Equal".into(),
        Key::Backtick => "Backquote".into(),
        Key::OpenBracket => "BracketLeft".into(),
        Key::CloseBracket => "BracketRight".into(),
        _ if name.len() == 1 && name.as_bytes()[0].is_ascii_uppercase() => format!("Key{name}"),
        _ if name.len() == 1 && name.as_bytes()[0].is_ascii_digit() => format!("Digit{name}"),
        _ => name.into(),
    }
}

/// While `app.binding_key` is set, capture the next key press as the binding.
pub fn capture_binding(app: &mut NestApp, ctx: &egui::Context) {
    let Some(bind) = app.binding_key.clone() else { return };
    let pressed = ctx.input_mut(|i| {
        let pos = i.events.iter().position(|e| matches!(e, Event::Key { pressed: true, repeat: false, .. }))?;
        match i.events.remove(pos) {
            Event::Key { key, physical_key, .. } => Some((key, physical_key)),
            _ => None,
        }
    });
    let Some((key, physical)) = pressed else { return };
    if key == Key::Escape {
        app.binding_key = None;
        app.sfx(Sfx::Back);
        return;
    }
    let code = js_code(physical.unwrap_or(key));
    match app.s["catalog"]["key_names"][code.as_str()].as_str().map(String::from) {
        None => {
            app.sfx(Sfx::Denied);
            app.toast(&format!("Unsupported key: {code}"), true);
        }
        Some(name) => {
            app.binding_key = None;
            app.sfx(Sfx::Confirm);
            common::set_setting_value(app, &bind, Some(&name));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::js_code;
    use eframe::egui::Key;

    #[test]
    fn js_codes() {
        for (k, code) in [(Key::A, "KeyA"), (Key::Num1, "Digit1"), (Key::ArrowUp, "ArrowUp"), (Key::Space, "Space"), (Key::ShiftLeft, "ShiftLeft"), (Key::F1, "F1"), (Key::OpenBracket, "BracketLeft"), (Key::Quote, "Quote")] {
            assert_eq!(js_code(k), code);
        }
    }
}
