//! MISSION BRIEFING (`#s-mis`): the per-game page with the 3D box art, project icon,
//! briefing and disc setup, sortie check, actions and the same-era titles.

use super::common::{self, s, CtaStyle, Primary};
use crate::gui::audio::Sfx;
use crate::gui::chrome::{self, Hint};
use crate::gui::draw::{self, Btn, PromptMode};
use crate::gui::input::Nav;
use crate::gui::theme::{self, alpha, font, hex, rgba, Face};
use crate::gui::{NestApp, Screen, Stage};
use crate::{api, assets};
use eframe::egui::{
    self, epaint::Vertex, text::LayoutJob, Align2, Color32, Galley, Mesh, Painter, Pos2, Rect, Shape, Stroke, TextFormat,
    TextureHandle, Ui, Vec2,
};
use serde_json::{json, Value};
use std::sync::Arc;

#[derive(Default)]
pub struct State {
    /// The disc path field (`#mis-disc-input`).
    disc_buf: String,
    /// Title id and disc path the field was last seeded from.
    disc_key: String,
}

/// Everything a click on this screen can do (the old `data-act` / `data-primary` / `data-jump`).
#[derive(Clone, Copy)]
enum Act {
    Primary(Primary),
    DiscCheck,
    DiscBrowse,
    CoverBrowse,
    CoverReset,
    LocateExe,
    OpenFolder(&'static str),
    InstallCur,
    CheckCur,
    OpenGithub,
    GameSettings,
    GameMods,
    Jump(usize),
    TopMenu,
    Coll,
}

pub fn show(app: &mut NestApp, ui: &mut Ui, stage: &Stage) {
    let t = app.cur().clone();
    let acc = common::acc_of(&t);
    let key = format!("{}|{}", s(&t["id"]), s(&t["disc"]["path"]));
    if app.st.mis.disc_key != key {
        app.st.mis.disc_buf = s(&t["disc"]["path"]).to_string();
        app.st.mis.disc_key = key;
    }
    let p = ui.painter().clone();
    let mut act = None;

    background(app, ui, &p, stage, &t);
    let case = box_case(app, ui, &p, stage, &t, acc);
    if let Some((k, bytes)) = t["icon"].as_str().and_then(assets::bundled_icon) {
        if let Some(tex) = app.tex.get_static(ui.ctx(), k, bytes) {
            let r = Rect::from_min_size(case.max - Vec2::new(114.0, 138.0), Vec2::splat(150.0));
            draw::image_contain(&p, &tex, r, Color32::WHITE);
        }
    }
    brief(app, ui, &p, stage, &t, acc, &mut act);
    linked(app, ui, &p, stage, &t, acc, &mut act);

    // `.cover-tools`
    let (mut x, y) = (stage.pad_x + 28.0, 736.0 + stage.extra_h * 0.25);
    let mut tools = vec![("CHOOSE COVER", Act::CoverBrowse)];
    if t["has_custom_cover"] == true {
        tools.push(("RESET ART", Act::CoverReset));
    }
    for (label, a) in tools {
        let w = common::smbtn_width(&p, label, 12.0, 14.0);
        if common::smbtn(ui, stage.r(x, y, w, 36.0), label, false, acc, true) {
            act = Some(a);
        }
        x += w + 10.0;
    }

    chrome::topbar(app, ui, stage, acc);
    let prim = common::primary_action_for(&t).0;
    let hints = [
        Hint::new(Btn::A, if prim == Primary::Play { "Sortie" } else { "Action" }),
        Hint::new(Btn::X, "Settings"),
        Hint::new(Btn::Y, "Mods"),
        Hint::new(Btn::Menu, "Menu"),
        Hint::new(Btn::B, "Collection").right(),
    ];
    match chrome::hints(app, ui, stage, &hints) {
        Some(0) => act = Some(Act::Primary(prim)),
        Some(1) => act = Some(Act::GameSettings),
        Some(2) => act = Some(Act::GameMods),
        Some(3) => act = Some(Act::TopMenu),
        Some(4) => act = Some(Act::Coll),
        _ => {}
    }

    // Indeterminate progress and the RUNNING blink animate.
    if app.titles().iter().any(|x| x["running"] == true) || t["download"]["busy"] == true {
        ui.ctx().request_repaint();
    }
    if let Some(a) = act {
        run(app, a);
    }
}

/// The `'mis'` branch of `handleNav`.
pub fn nav(app: &mut NestApp, a: Nav) {
    match a {
        Nav::Back => app.go(Screen::Coll),
        Nav::Select => {
            let kind = common::primary_action_for(app.cur()).0;
            common::run_primary(app, kind);
        }
        Nav::Briefing => run(app, Act::GameSettings),
        Nav::Secondary => run(app, Act::GameMods),
        _ => {}
    }
}

fn run(app: &mut NestApp, a: Act) {
    let cur = app.cur().clone();
    let (id, name) = (s(&cur["id"]).to_string(), s(&cur["name"]).to_string());
    let app_name = s(&cur["release"]["app_name"]).to_string();
    match a {
        Act::Primary(kind) => common::run_primary(app, kind),
        Act::DiscCheck => {
            let path = app.st.mis.disc_buf.trim().to_string();
            if path.is_empty() {
                app.sfx(Sfx::Denied);
                app.toast("Enter a disc path or click BROWSE.", true);
            } else {
                app.sfx(Sfx::Confirm);
                common::verify_disc(app, &id, &path);
            }
        }
        Act::DiscBrowse => {
            app.sfx(Sfx::Confirm);
            common::browse_disc(app, &id);
        }
        Act::CoverBrowse => {
            app.sfx(Sfx::Confirm);
            app.api_bg("game/cover/browse", json!({ "game": id }), move |app, j| {
                let Some(path) = j["path"].as_str().filter(|p| !p.is_empty()) else { return };
                if app.api("game/cover", json!({ "game": id, "path": path })).is_some_and(|r| r["ok"] == true) {
                    app.toast(&format!("Updated box art for {name}."), false);
                }
            });
        }
        Act::CoverReset => {
            app.sfx(Sfx::Back);
            if app.api("game/cover/reset", json!({ "game": id })).is_some_and(|r| r["ok"] == true) {
                app.toast("Restored placeholder cover art.", false);
            }
        }
        Act::LocateExe => {
            app.sfx(Sfx::Confirm);
            app.api_bg("game/exe/browse", json!({ "game": id }), move |app, j| {
                let Some(path) = j["path"].as_str().filter(|p| !p.is_empty()) else { return };
                if app.api("game/exe", json!({ "game": id, "path": path })).is_some_and(|r| r["ok"] == true) {
                    app.toast(&format!("Linked local executable for {name}."), false);
                }
            });
        }
        Act::OpenFolder(what) => {
            app.sfx(Sfx::Confirm);
            app.api("game/open", json!({ "game": id, "what": what }));
        }
        Act::InstallCur => {
            app.sfx(Sfx::Confirm);
            app.toast(&format!("Downloading {app_name}..."), false);
            app.api("game/install", json!({ "game": id }));
        }
        Act::CheckCur => {
            app.sfx(Sfx::Confirm);
            app.toast(&format!("Checking GitHub for {app_name} updates..."), false);
            app.api_bg("releases/check", json!({ "game": id }), |_, _| {});
        }
        Act::OpenGithub => {
            app.sfx(Sfx::Confirm);
            if app.api("game/release/open", json!({ "game": id })).is_some() {
                app.toast("Opened GitHub releases in browser.", false);
            }
        }
        Act::GameSettings | Act::GameMods => {
            app.set_scope = common::scope_for_cur(app);
            app.go(if matches!(a, Act::GameSettings) { Screen::Settings } else { Screen::Mods });
        }
        Act::Jump(i) => {
            app.sel_idx = i;
            app.sfx(Sfx::Confirm);
        }
        Act::TopMenu => chrome::open_top_menu(app),
        Act::Coll => app.go(Screen::Coll),
    }
}

// ---------------------------------------------------------------- background

/// `.bg` (blurred, saturated cover or palette fallback), `.wash` and `.grid`.
fn background(app: &mut NestApp, ui: &Ui, p: &Painter, stage: &Stage, t: &Value) {
    let (bg0, bg1) = cover_bg_colors(t);
    draw::gradient(p, stage.rect, true, &[(0.0, bg0), (1.0, bg1)]);
    if let Some(url) = t["cover_url"].as_str() {
        let (l, id) = (Arc::clone(&app.l), s(&t["id"]).to_string());
        let tex = app.tex.get(ui.ctx(), &format!("mis-bg:{url}"), move || blurred(&api::cover_bytes(&l, &id)?));
        if let Some(tex) = tex {
            let r = stage.rect.expand(60.0);
            let r = Rect::from_center_size(r.center(), r.size() * 1.15);
            draw::image_cover(p, &tex, r, 0.5, 0.3, Color32::WHITE);
        }
    }
    let wash = |a: f32| rgba(3, 6, 14, a);
    draw::gradient(p, stage.rect, false, &[(0.0, wash(0.55)), (0.44, wash(0.92)), (1.0, wash(0.97))]);
    draw::gradient(p, stage.rect, true, &[(0.64, Color32::TRANSPARENT), (1.0, wash(0.94))]);
    let line = rgba(63, 180, 255, 0.045);
    for i in 0..=(stage.h / 40.0) as usize {
        p.rect_filled(stage.r(0.0, i as f32 * 40.0, stage.w, 1.0), 0.0, line);
    }
    for i in 0..=(stage.w / 40.0) as usize {
        p.rect_filled(stage.r(i as f32 * 40.0, 0.0, 1.0, stage.h), 0.0, line);
    }
}

fn cover_bg_colors(t: &Value) -> (Color32, Color32) {
    let bg = t["cover"]["bg"].as_array();
    let c0 = bg.and_then(|a| a.first()).and_then(|v| v.as_str()).map(theme::parse_hex).unwrap_or(hex(0x060b18));
    let c1 = bg.and_then(|a| a.get(1)).and_then(|v| v.as_str()).map(theme::parse_hex).unwrap_or(hex(0x16243f));
    (c0, c1)
}

/// The CSS `filter: blur(30px) saturate(1.6) brightness(.7)` baked into a small PNG that
/// linear filtering stretches smoothly over the stage.
fn blurred(bytes: &[u8]) -> Option<Vec<u8>> {
    use image::imageops::{self, FilterType};
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let w = 128;
    let h = ((img.height() as f32 * w as f32 / img.width().max(1) as f32).round() as u32).max(1);
    // 30px of blur on a ~2000px-wide background is ~2px at 128px.
    let mut out = imageops::blur(&imageops::resize(&img, w, h, FilterType::Triangle), 2.0);
    for px in out.pixels_mut() {
        let [r, g, b, _] = px.0.map(f32::from);
        let l = 0.213 * r + 0.715 * g + 0.072 * b;
        for (i, c) in [r, g, b].into_iter().enumerate() {
            px.0[i] = ((l + (c - l) * 1.6) * 0.7).clamp(0.0, 255.0) as u8;
        }
    }
    let mut buf = Vec::new();
    image::DynamicImage::ImageRgba8(out).write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png).ok()?;
    Some(buf)
}

// ---------------------------------------------------------------- 3D box art

/// `.case3d`: the case under `perspective:1400px` with `rotateY(18deg) rotateX(3deg)`,
/// projected from case-local CSS px to the screen.
struct Proj {
    left: Pos2,
    w: f32,
    h: f32,
}

impl Proj {
    fn at(&self, x: f32, y: f32) -> Pos2 {
        let (cx, cy) = (x - self.w / 2.0, y - self.h / 2.0);
        let (sx, cxr) = 3f32.to_radians().sin_cos();
        let (sy, cyr) = 18f32.to_radians().sin_cos();
        let (y1, z1) = (cy * cxr, cy * sx);
        let (x2, z2) = (cx * cyr + z1 * sy, -cx * sy + z1 * cyr);
        // Perspective origin is the center of the 440px-wide `.left` box.
        let o = Vec2::new(220.0, self.h / 2.0);
        let pt = Vec2::new(self.w / 2.0 + x2, self.h / 2.0 + y1);
        self.left + o + (pt - o) * (1400.0 / (1400.0 - z2))
    }

    /// Fill case-local `r` with a subdivided mesh so gradients and the cover warp with the
    /// perspective. `col(u, v)` colors each vertex; `tex` maps `r` onto a texture region.
    fn quad(&self, p: &Painter, r: Rect, tex: Option<(&TextureHandle, Rect)>, col: impl Fn(f32, f32) -> Color32) {
        const N: u32 = 12;
        let mut mesh = tex.map_or_else(Mesh::default, |(t, _)| Mesh::with_texture(t.id()));
        for j in 0..=N {
            for i in 0..=N {
                let (u, v) = (i as f32 / N as f32, j as f32 / N as f32);
                let uv = tex.map_or(egui::epaint::WHITE_UV, |(_, uv)| uv.lerp_inside(Vec2::new(u, v)));
                mesh.vertices.push(Vertex { pos: self.at(r.min.x + u * r.width(), r.min.y + v * r.height()), uv, color: col(u, v) });
            }
        }
        for j in 0..N {
            for i in 0..N {
                let k = j * (N + 1) + i;
                mesh.add_triangle(k, k + 1, k + N + 1);
                mesh.add_triangle(k + 1, k + N + 2, k + N + 1);
            }
        }
        p.add(Shape::mesh(mesh));
    }
}

/// Color at `t` along CSS-style gradient stops.
fn stop_color(stops: &[(f32, Color32)], t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    for w in stops.windows(2) {
        let ((a, ca), (b, cb)) = (w[0], w[1]);
        if t <= b {
            return common::lerp_color(ca, cb, if b > a { (t - a) / (b - a) } else { 1.0 });
        }
    }
    stops.last().map_or(Color32::TRANSPARENT, |s| s.1)
}

fn box_case(app: &mut NestApp, ui: &Ui, p: &Painter, stage: &Stage, t: &Value, acc: Color32) -> Rect {
    let plat = s(&t["plat"]);
    let h = match plat {
        "PS1" => 420.0,
        "PS2" => 560.0,
        "PS3" | "X360" => 465.0,
        _ => 580.0,
    };
    let w = common::case_width(plat, h);
    let pr = Proj { left: stage.at(stage.pad_x + 28.0, 116.0 + stage.extra_h * 0.25), w, h };
    let corners = [pr.at(0.0, 0.0), pr.at(w, 0.0), pr.at(w, h), pr.at(0.0, h)];
    let bb = Rect::from_points(&corners);
    // `box-shadow: 30px 40px 80px rgba(0,0,0,.7), 0 0 110px -24px var(--acc)`
    soft_rect(p, bb.shrink(24.0), 110.0, acc);
    soft_rect(p, bb.translate(Vec2::new(30.0, 40.0)), 80.0, rgba(0, 0, 0, 0.7));

    let full = Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h));
    let (pad, body, border): ([f32; 4], Vec<(f32, Color32)>, Color32) = match plat {
        "PS2" => ([7.0, 5.0, 5.0, 5.0], vec![(0.0, Color32::BLACK), (0.06, hex(0x16181d)), (1.0, hex(0x0b0c0f))], hex(0x2a2d35)),
        "PS1" => (
            [12.0, 3.0, 3.0, 3.0],
            vec![(0.0, rgba(220, 235, 255, 0.35)), (0.08, rgba(255, 255, 255, 0.12)), (1.0, rgba(255, 255, 255, 0.08))],
            rgba(255, 255, 255, 0.35),
        ),
        "PS3" | "X360" => (
            [7.0, 22.0, 5.0, 5.0],
            vec![(0.0, rgba(190, 215, 250, 0.28)), (0.06, hex(0x171c28)), (1.0, hex(0x0c0f17))],
            rgba(190, 215, 250, 0.36),
        ),
        _ => ([6.0; 4], vec![(0.0, hex(0x1b1d22)), (1.0, hex(0x0b0c0f))], hex(0x33363f)),
    };
    let vertical = !matches!(plat, "PS1" | "PS2" | "PS3" | "X360");
    pr.quad(p, full, None, |u, v| stop_color(&body, if vertical { v } else { u }));
    let cov = Rect::from_min_max(Pos2::new(pad[0], pad[1]), Pos2::new(w - pad[2], h - pad[3]));
    let (bg0, bg1) = cover_bg_colors(t);
    pr.quad(p, cov, None, |_, v| common::lerp_color(bg0, bg1, v));
    if let Some(tex) = common::cover_tex(app, ui.ctx(), t) {
        // `object-fit: cover; object-position: center 30%`
        let [iw, ih] = tex.resolution().map(|v| v as f32);
        let k = (cov.width() / iw).max(cov.height() / ih);
        let (vw, vh) = (cov.width() / (iw * k), cov.height() / (ih * k));
        let (u0, v0) = ((1.0 - vw) * 0.5, (1.0 - vh) * 0.3);
        let uv = Rect::from_min_size(Pos2::new(u0, v0), Vec2::new(vw, vh));
        pr.quad(p, cov, Some((&tex, uv)), |_, _| Color32::WHITE);
    } else {
        // Stylized placeholder cover inside the 3D case when no cover image is bundled/set.
        pr.quad(p, Rect::from_min_size(cov.min, Vec2::new(cov.width(), 4.0)), None, |_, _| acc);
        let sub = t["cover"]["sub"].as_str().unwrap_or(s(&t["short_name"])).to_uppercase();
        let code = s(&t["code"]).to_uppercase();
        draw::text(p, pr.at(cov.center().x, cov.min.y + 42.0), Align2::CENTER_CENTER, "ARMORED CORE", Face::Raj700, 14.0, alpha(Color32::WHITE, 0.72), 0.35);
        let sub_g = layout(p, &sub, Face::Orb900, 26.0, Color32::WHITE, 0.08, cov.width() - 48.0, 30.0);
        let sc = pr.at(cov.center().x, cov.center().y - 16.0);
        p.galley(Pos2::new(sc.x - sub_g.size().x / 2.0, sc.y - sub_g.size().y / 2.0), sub_g, Color32::WHITE);
        draw::text(p, pr.at(cov.center().x, cov.max.y - 36.0), Align2::CENTER_CENTER, &format!("{code} · {plat}"), Face::Orb700, 11.0, acc, 0.25);
    }
    let edge: Vec<Pos2> = [(0.5, 0.5), (w - 0.5, 0.5), (w - 0.5, h - 0.5), (0.5, h - 0.5)].iter().map(|&(x, y)| pr.at(x, y)).collect();
    p.add(Shape::closed_line(edge, Stroke::new(1.0, border)));
    // `.case:after` sheen, `linear-gradient(115deg, ...)`.
    let sheen = [
        (0.0, rgba(255, 255, 255, 0.22)),
        (0.28, rgba(255, 255, 255, 0.05)),
        (0.42, Color32::TRANSPARENT),
        (0.7, Color32::TRANSPARENT),
        (1.0, rgba(255, 255, 255, 0.06)),
    ];
    let (sa, ca) = 115f32.to_radians().sin_cos();
    let len = (w * sa).abs() + (h * ca).abs();
    pr.quad(p, full, None, |u, v| stop_color(&sheen, ((u - 0.5) * w * sa - (v - 0.5) * h * ca) / len + 0.5));
    bb
}

/// A blurred rect like CSS `box-shadow`: rings fading out over `blur`.
fn soft_rect(p: &Painter, r: Rect, blur: f32, color: Color32) {
    const N: usize = 16;
    for i in (1..=N).rev() {
        let k = i as f32 / N as f32;
        let a = 0.3 * (1.0 - k).powf(1.6) * color.a() as f32 / 255.0;
        p.rect_filled(r.expand(blur * (k - 0.5)), egui::CornerRadius::same((blur * k * 0.5) as u8), alpha(color, a));
    }
}

/// Round soft shadow.
fn soft_circle(p: &Painter, c: Pos2, r: f32, blur: f32, color: Color32) {
    for i in (1..=8).rev() {
        let k = i as f32 / 8.0;
        p.circle_filled(c, r + blur * k, alpha(color, (1.0 - k) * 0.3 * color.a() as f32 / 255.0));
    }
}

// ---------------------------------------------------------------- briefing column

/// Letter-spaced text with a CSS line height, wrapped at `wrap`.
fn layout(p: &Painter, text: &str, face: Face, size: f32, color: Color32, em: f32, wrap: f32, line_h: f32) -> Arc<Galley> {
    let mut job = LayoutJob::default();
    job.append(text, 0.0, TextFormat { font_id: font(face, size), color, extra_letter_spacing: em * size, line_height: Some(line_h), ..Default::default() });
    job.wrap.max_width = wrap;
    p.layout_job(job)
}

/// `.panel` box with its accent corner bracket.
fn panel(p: &Painter, r: Rect, acc: Color32) {
    p.rect_filled(r, 0.0, rgba(6, 14, 28, 0.76));
    // `color-mix(in srgb, var(--acc) 28%, rgba(255,255,255,.1))`
    let mix = |c: u8| ((0.28 * c as f32 + 0.072 * 255.0) / 0.352).min(255.0) as u8;
    p.rect_stroke(r, 0.0, Stroke::new(1.0, rgba(mix(acc.r()), mix(acc.g()), mix(acc.b()), 0.352)), egui::StrokeKind::Inside);
    p.rect_filled(Rect::from_min_size(r.min - Vec2::splat(1.0), Vec2::new(16.0, 2.0)), 0.0, acc);
    p.rect_filled(Rect::from_min_size(r.min - Vec2::splat(1.0), Vec2::new(2.0, 16.0)), 0.0, acc);
}

/// `.panel h4` with its right-aligned span; returns its height plus margin.
fn panel_head(p: &Painter, left: f32, right: f32, y: f32, title: &str, tag: &str) -> f32 {
    let cy = y + 7.5;
    let col = hex(0x8bb4e2);
    draw::text(p, Pos2::new(left, cy), Align2::LEFT_CENTER, title, Face::Orb700, 12.0, col, 0.26);
    draw::text(p, Pos2::new(right, cy), Align2::RIGHT_CENTER, &tag.to_uppercase(), Face::Orb700, 12.0, col, 0.26);
    25.0
}

fn summarize_vals(app: &NestApp, t: &Value) -> Value {
    if t["settings"]["values"].is_object() { t["settings"]["values"].clone() } else { app.s["unified_settings"].clone() }
}

/// A setting as the old `vals.key || dflt`.
fn val(vals: &Value, key: &str, dflt: &str) -> String {
    match &vals[key] {
        Value::String(v) if !v.is_empty() => v.clone(),
        Value::Null | Value::String(_) | Value::Bool(false) => dflt.into(),
        v => v.to_string(),
    }
}

/// `summarizeDisplay`.
fn summarize_display(vals: &Value, t: &Value) -> String {
    let res = val(vals, "resolution", "original");
    let res = match res.as_str() {
        "original" => "1x".into(),
        "6x" => "4K".into(),
        "display" => "Native".into(),
        _ => res,
    };
    let fps = match val(vals, "frame_rate", "60").as_str() {
        "unlocked" => "Unlocked".into(),
        "display" => "Display Hz".into(),
        f => format!("{f} Hz"),
    };
    let mut parts = vec![res];
    let mut add = |key: &str, shown: String| {
        if crate::ini::supports_setting(t, key) {
            parts.push(shown);
        }
    };
    add("frame_rate", fps);
    if val(vals, "hdr", "off") == "on" {
        add("hdr", "HDR10".into());
    }
    add("aspect", val(vals, "aspect", "4:3"));
    parts.join(" · ")
}

/// `summarizeMods`.
fn summarize_mods(vals: &Value, t: &Value) -> String {
    let val = |vals: &Value, k: &str, dflt: &str| if crate::ini::supports_setting(t, k) { val(vals, k, dflt) } else { "off".into() };
    let mut parts = Vec::new();
    if val(vals, "hd_textures", "on") == "on" {
        parts.push(format!("HD {}", val(vals, "hd_texture_scale", "4x")));
    }
    if val(vals, "hd_fonts", "on") == "on" {
        parts.push("HD Fonts".into());
    }
    let files = t["texture_pack"]["files"].as_u64().unwrap_or(0);
    if val(vals, "texture_pack", "on") == "on" && files > 0 {
        parts.push(format!("{files} custom"));
    }
    if parts.is_empty() { "Original assets".into() } else { parts.join(" · ") }
}

fn brief(app: &mut NestApp, ui: &mut Ui, p: &Painter, stage: &Stage, t: &Value, acc: Color32, act: &mut Option<Act>) {
    let left = stage.rect.min.x + stage.pad_x + 542.0;
    let right = stage.rect.min.x + stage.w - stage.pad_x - 8.0;
    let width = right - left;
    let mut y = stage.rect.min.y + 98.0 + stage.extra_h * 0.22;
    let era = common::era_of(app, s(&t["era"]));
    let year = if t["year"].is_string() { s(&t["year"]).to_string() } else { t["year"].to_string() };
    let mis = format!("MISSION {} · {} · {} {year}", s(&t["mission"]), s(&era["name"]), s(&t["plat"])).to_uppercase();
    draw::text(p, Pos2::new(left, y + 9.0), Align2::LEFT_CENTER, &mis, Face::Raj700, 14.0, acc, 0.4);
    y += 17.9 + 6.0;
    let h2 = layout(p, &s(&t["name"]).to_uppercase(), Face::Orb900, 46.0, theme::TXT, 0.04, width, 48.3);
    let h2_h = h2.size().y;
    p.galley(Pos2::new(left, y), h2, theme::TXT);
    y += h2_h + 2.0;
    draw::text(p, Pos2::new(left, y + 14.0), Align2::LEFT_CENTER, s(&t["code"]), Face::Raj700, 22.0, theme::AMBER, 0.55);
    y += 28.0 + 18.0;

    let dl = &t["download"];
    let busy = dl["busy"] == true;
    let has_release = !t["release"].is_null();
    let installed = t["installed"] == true;
    let disc = &t["disc"];
    let disc_ok = disc["status"] == "verified";
    let own_setup = !t["own_setup"].is_null();

    // Column geometry: `grid-template-columns: 1.05fr 1fr; gap: 22px`.
    let c1w = (width - 22.0) * 1.05 / 2.05;
    let (x1, x2) = (left, left + c1w + 22.0);
    let (in1, in2) = ((x1 + 21.0, x1 + c1w - 21.0), (x2 + 21.0, right - 21.0));
    let top = y + 17.0;

    // Panel 1 content heights.
    let brief_text = if s(&t["briefing"]).is_empty() { s(&t["blurb"]) } else { s(&t["briefing"]) };
    let para = layout(p, brief_text, Face::Raj500, 16.0, hex(0xc4d2e4), 0.0, in1.1 - in1.0, 22.4);
    let msg_col = if disc_ok {
        theme::OK
    } else if disc["status"] != "missing" && !own_setup {
        hex(0xff7b88)
    } else {
        hex(0x9eb5d0)
    };
    let msg = layout(p, s(&disc["message"]), Face::Raj600, 14.0, msg_col, 0.0, in1.1 - in1.0, 18.9);
    let h1 = 25.0 + para.size().y + 10.0 + if own_setup { 0.0 } else { 44.0 } + msg.size().y.max(20.0);

    // Panel 2 rows.
    let disc_label = if own_setup {
        if disc_ok { "Files found ✓" } else { "Set up on first launch" }.into()
    } else if disc_ok {
        let region = s(&disc["region"]);
        format!("{}{} ✓", s(&disc["boot"]), if region.is_empty() { String::new() } else { format!(" ({region})") })
    } else if disc["status"] == "missing" {
        "Not selected".into()
    } else {
        s(&disc["status"]).replacen('_', " ", 1)
    };
    let build_text = if !has_release {
        "Not yet recompiled".into()
    } else if busy {
        s(&dl["message"]).to_string()
    } else if installed {
        let v = s(&t["installed_version"]);
        let base = if v.is_empty() { "Local build".into() } else { format!("v{v}") };
        let upd = if dl["update_available"] == true { format!(" · v{} available", s(&dl["latest_version"])) } else { " · up to date".into() };
        base + &upd
    } else if !s(&dl["latest_version"]).is_empty() {
        format!("Not installed (v{} on GitHub)", s(&dl["latest_version"]))
    } else {
        "Not installed".into()
    };
    let vals = summarize_vals(app, t);
    let warn_t = theme::AMBER;
    let rows: [(&str, String, Color32); 5] = [
        ("Disc image", disc_label, if disc_ok { theme::OK } else { warn_t }),
        ("Port build", build_text, if installed { theme::OK } else if has_release { warn_t } else { theme::TXT }),
        ("Display", if own_setup { "F9 in the game".into() } else { summarize_display(&vals, t) }, theme::TXT),
        ("Mods", if own_setup { "Not supported".into() } else { summarize_mods(&vals, t) }, theme::TXT),
        ("Play time", common::format_time(t["play_seconds"].as_f64().unwrap_or(0.0)), theme::TXT),
    ];
    let folders: &[(&str, Act)] = &[
        ("DATA", Act::OpenFolder("data")),
        ("SAVES", Act::OpenFolder("saves")),
        ("MODS", Act::OpenFolder("texture_pack")),
        ("LOG", Act::OpenFolder("log")),
        ("LOCATE EXE", Act::LocateExe),
    ];
    // `.folder-strip` wraps its buttons.
    let mut strip = Vec::new();
    let (mut fx, mut fy) = (in2.0, 0.0);
    if has_release {
        for (i, (label, _)) in folders.iter().enumerate() {
            // VENIDE has no texture packs, and its logs are somewhere else
            if own_setup && matches!(*label, "MODS" | "LOG") {
                continue;
            }
            let w = common::smbtn_width(p, label, 12.0, 14.0);
            if fx + w > in2.1 && fx > in2.0 {
                fx = in2.0;
                fy += 44.0;
            }
            strip.push((i, fx, fy, w));
            fx += w + 8.0;
        }
    }
    let h2c = 25.0 + 32.0 * 5.0 + if busy { 17.0 } else { 0.0 } + if has_release { 12.0 + fy + 36.0 } else { -1.0 };
    let ph = h1.max(h2c) + 34.0;
    let pr1 = Rect::from_min_size(Pos2::new(x1, y), Vec2::new(c1w, ph));
    let pr2 = Rect::from_min_max(Pos2::new(x2, y), Pos2::new(right, y + ph));
    panel(p, pr1, acc);
    panel(p, pr2, acc);

    // Panel 1: briefing & disc setup.
    let tag = if s(&t["serial"]).is_empty() { s(&t["executable"]) } else { s(&t["serial"]) };
    let mut py = top + panel_head(p, in1.0, in1.1, top, "BRIEFING & DISC SETUP", tag);
    let para_h = para.size().y;
    p.galley(Pos2::new(in1.0, py), para, Color32::WHITE);
    py += para_h + 10.0;
    if !own_setup {
        disc_field(app, ui, p, in1, py, acc, act);
        py += 44.0;
    }
    p.galley(Pos2::new(in1.0, py), msg, Color32::WHITE);

    // Panel 2: sortie check.
    let tag = if has_release { s(&t["release"]["github"]) } else { "RESERVED" };
    let mut py = top + panel_head(p, in2.0, in2.1, top, "SORTIE CHECK", tag);
    for (i, (label, value, col)) in rows.iter().enumerate() {
        let cy = py + 6.0 + 9.5;
        draw::text(p, Pos2::new(in2.0, cy), Align2::LEFT_CENTER, label, Face::Raj600, 15.0, hex(0x7f93b0), 0.06);
        draw::text(p, Pos2::new(in2.1, cy), Align2::RIGHT_CENTER, value, Face::Raj600, 15.0, *col, 0.06);
        py += 31.0;
        if i < 4 || has_release {
            p.rect_filled(Rect::from_min_max(Pos2::new(in2.0, py), Pos2::new(in2.1, py + 1.0)), 0.0, rgba(255, 255, 255, 0.06));
        }
        py += 1.0;
        if i == 1 && busy {
            progress(ui, p, Rect::from_min_max(Pos2::new(in2.0, py + 6.0), Pos2::new(in2.1, py + 11.0)), dl, acc);
            py += 17.0;
        }
    }
    py += 12.0;
    for (i, fx, fy, w) in strip {
        if common::smbtn(ui, Rect::from_min_size(Pos2::new(fx, py + fy), Vec2::new(w, 36.0)), folders[i].0, false, acc, true) {
            *act = Some(folders[i].1);
        }
    }

    // `.row2` actions.
    let y = y + ph + 18.0;
    let (prim, plabel, pstyle) = common::primary_action_for(t);
    let mode_k = if app.prompt_mode() == PromptMode::Keyboard { "ENTER" } else { "A" };
    let plabel = if prim == Primary::Play && disc_ok { "▶ SORTIE".into() } else { plabel };
    let look = match pstyle {
        CtaStyle::Dis => Look::Dis,
        CtaStyle::Live => Look::Solid(theme::ICE),
        CtaStyle::Warn => Look::Solid(theme::AMBER),
        CtaStyle::Plain => Look::Solid(acc),
    };
    let k = (prim != Primary::Disabled).then_some(mode_k);
    if cta(ui, p, Rect::from_min_size(Pos2::new(left, y), Vec2::new(300.0, 56.0)), &plabel, look, 18.0, k, acc) {
        *act = Some(Act::Primary(prim));
    }
    let gh_w = if has_release { draw::text_width(p, "GITHUB", Face::Orb900, 13.0, 0.2) + 13.0 * 0.2 + 36.0 } else { 0.0 };
    let n_gap = if has_release { 4.0 } else { 3.0 };
    let fw = (width - 300.0 - gh_w - 12.0 * n_gap) / 3.0;
    let mut x = left + 312.0;
    let mut ghost = |label: &str, look: Look, w: f32| {
        let hit = cta(ui, p, Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, 56.0)), label, look, 13.0, None, acc);
        x += w + 12.0;
        hit
    };
    if ghost("SETTINGS", Look::Ghost, fw) {
        *act = Some(Act::GameSettings);
    }
    if ghost("MODS", Look::Ghost, fw) {
        *act = Some(Act::GameMods);
    }
    if has_release {
        let upd = dl["update_available"] == true;
        let label = if busy {
            "CHECKING...".into()
        } else if !installed {
            "DOWNLOAD".into()
        } else if upd {
            format!("UPDATE V{}", s(&dl["latest_version"]).to_uppercase())
        } else {
            "CHECK UPDATES".into()
        };
        if ghost(&label, Look::Ghost, fw) {
            *act = Some(if upd || !installed { Act::InstallCur } else { Act::CheckCur });
        }
        if ghost("GITHUB", Look::Ghost, gh_w) {
            *act = Some(Act::OpenGithub);
        }
    } else {
        ghost("NO RELEASE", Look::GhostDis, fw);
    }
}

/// The disc path field with CHECK and BROWSE.
fn disc_field(app: &mut NestApp, ui: &mut Ui, p: &Painter, in1: (f32, f32), py: f32, acc: Color32, act: &mut Option<Act>) {
    let (cw, bw) = (common::smbtn_width(p, "CHECK", 12.0, 14.0), common::smbtn_width(p, "BROWSE", 12.0, 14.0));
    let browse = Rect::from_min_size(Pos2::new(in1.1 - bw, py), Vec2::new(bw, 36.0));
    let check = Rect::from_min_size(Pos2::new(browse.min.x - 8.0 - cw, py), Vec2::new(cw, 36.0));
    let field = Rect::from_min_max(Pos2::new(in1.0, py), Pos2::new(check.min.x - 8.0, py + 36.0));
    if common::text_field(ui, field, &mut app.st.mis.disc_buf, "Path to .iso, .chd, or .cue disc image", "mis-disc", acc) {
        *act = Some(Act::DiscCheck);
    }
    if common::smbtn(ui, check, "CHECK", false, acc, true) {
        *act = Some(Act::DiscCheck);
    }
    if common::smbtn(ui, browse, "BROWSE", true, acc, true) {
        *act = Some(Act::DiscBrowse);
    }
}

/// `.progress` (indeterminate `.indet` when the total is unknown).
fn progress(ui: &Ui, p: &Painter, r: Rect, dl: &Value, acc: Color32) {
    p.rect_filled(r, 0.0, rgba(255, 255, 255, 0.12));
    let total = dl["total"].as_f64().unwrap_or(0.0);
    let bar = if total > 0.0 {
        let pct = (dl["downloaded"].as_f64().unwrap_or(0.0) / total).min(1.0) as f32;
        Rect::from_min_size(r.min, Vec2::new(r.width() * pct, r.height()))
    } else {
        // `@keyframes indet`: a 35% bar sliding from -110% to 320% of its width, ease-in-out over 1.2s.
        let ph = (ui.ctx().input(|i| i.time) / 1.2).fract() as f32;
        let e = ph * ph * (3.0 - 2.0 * ph);
        let bw = r.width() * 0.35;
        Rect::from_min_size(Pos2::new(r.min.x + bw * (-1.1 + 4.3 * e), r.min.y), Vec2::new(bw, r.height()))
    };
    let p = p.with_clip_rect(r.intersect(p.clip_rect()));
    draw::glow(&p, bar, alpha(acc, 0.8), 12.0, 0.0);
    p.rect_filled(bar, 0.0, acc);
}

/// `.cta` variants used here.
#[derive(Clone, Copy)]
enum Look {
    Solid(Color32),
    Dis,
    Ghost,
    GhostDis,
}

/// A `.cta` button clipped like `clip-path: polygon(0 0, 100%-16px 0, 100% 16px, 100% 100%,
/// 16px 100%, 0 100%-16px)`. Solid buttons wrap their label and show the `.k` prompt;
/// ghosts center it. Returns true on click.
fn cta(ui: &mut Ui, p: &Painter, r: Rect, label: &str, look: Look, size: f32, k: Option<&str>, acc: Color32) -> bool {
    let resp = (!matches!(look, Look::Dis | Look::GhostDis)).then(|| common::hit(ui, r, ("mis-cta", label)));
    let hot = resp.as_ref().is_some_and(|r| r.hovered());
    let clicked = resp.is_some_and(|r| r.clicked());
    let (bg, col) = match look {
        Look::Solid(c) => (if hot { common::brighten(c, 1.12) } else { c }, hex(0x02050c)),
        Look::Dis | Look::GhostDis => (rgba(255, 255, 255, 0.08), hex(0x7f93b0)),
        Look::Ghost => (rgba(255, 255, 255, if hot { 0.13 } else { 0.06 }), if hot { Color32::WHITE } else { hex(0xdfe9f6) }),
    };
    draw::poly(p, draw::slanted(r, 16.0), bg, Stroke::NONE);
    if matches!(look, Look::Ghost | Look::GhostDis) {
        // The outline is clipped away along the cut corners.
        let o = Stroke::new(1.0, if hot { acc } else { rgba(255, 255, 255, 0.18) });
        draw::slanted_outline(p, r, 16.0, o);
        draw::text(p, r.center(), Align2::CENTER_CENTER, label, Face::Orb900, size, col, 0.2);
        return clicked;
    }
    let kw = k.map_or(0.0, |k| draw::text_width(p, k, Face::Raj700, 12.0, 0.2) + 14.0);
    let g = layout(p, label, Face::Orb900, size, col, 0.2, r.width() - 44.0 - kw, size * 1.25);
    let gh = g.size().y;
    p.galley(Pos2::new(r.left() + 22.0, r.center().y - gh / 2.0), g, col);
    if let Some(k) = k {
        draw::text(p, Pos2::new(r.right() - 22.0, r.center().y), Align2::RIGHT_CENTER, k, Face::Raj700, 12.0, alpha(col, 0.72), 0.2);
    }
    clicked
}

// ---------------------------------------------------------------- same era

fn linked(app: &mut NestApp, ui: &mut Ui, p: &Painter, stage: &Stage, t: &Value, acc: Color32, act: &mut Option<Act>) {
    let left = stage.rect.min.x + stage.pad_x + 542.0;
    let right = stage.rect.min.x + stage.w - stage.pad_x - 8.0;
    let bottom = stage.rect.min.y + stage.h - 112.0;
    let sibs: Vec<(usize, Value)> =
        app.titles().iter().enumerate().filter(|(_, x)| x["era"] == t["era"] && x["id"] != t["id"]).take(3).map(|(i, x)| (i, x.clone())).collect();
    let n = sibs.len() as f32;
    let w = if sibs.is_empty() { 0.0 } else { ((right - left - 14.0 * (n - 1.0)) / n).min(340.0) };
    let text_w = w - 26.0 - 48.0 - 12.0;
    let names: Vec<Arc<Galley>> =
        sibs.iter().map(|(_, x)| layout(p, &s(&x["name"]).to_uppercase(), Face::Orb900, 13.0, theme::TXT, 0.08, text_w, 16.5)).collect();
    let text_h = |g: &Arc<Galley>| 15.3 + 2.0 + g.size().y + 2.0 + 18.0;
    let h = names.iter().map(|g| text_h(g).max(68.0) + 18.0).fold(0.0, f32::max);
    let top = bottom - h;
    draw::text(p, Pos2::new(left, top - 22.0), Align2::LEFT_TOP, "SAME ERA", Face::Orb700, 11.0, hex(0x7fa6d3), 0.3);
    let blink = 1.0 - 0.72 * (1.0 - ((ui.ctx().input(|i| i.time) / 1.2).fract() as f32 * 2.0 - 1.0).abs());
    for (k, ((i, x), name)) in sibs.iter().zip(names).enumerate() {
        let base = Rect::from_min_size(Pos2::new(left + k as f32 * (w + 14.0), top), Vec2::new(w, h));
        let resp = common::hit(ui, base, ("mis-lk", *i));
        if resp.clicked() {
            *act = Some(Act::Jump(*i));
        }
        let r = if resp.hovered() { base.translate(Vec2::new(0.0, -2.0)) } else { base };
        p.rect_filled(r, 0.0, rgba(6, 14, 28, 0.76));
        p.rect_stroke(r, 0.0, Stroke::new(1.0, if resp.hovered() { acc } else { rgba(255, 255, 255, 0.11) }), egui::StrokeKind::Inside);
        let img = Rect::from_min_size(Pos2::new(r.left() + 13.0, r.center().y - 34.0), Vec2::new(48.0, 68.0));
        if let Some(tex) = common::cover_tex(app, ui.ctx(), x) {
            draw::image_cover(p, &tex, img, 0.5, 0.5, Color32::WHITE);
        } else {
            let (bg0, bg1) = cover_bg_colors(x);
            draw::gradient(p, img, true, &[(0.0, bg0), (1.0, bg1)]);
            p.rect_stroke(img, 0.0, Stroke::new(1.0, alpha(common::acc_of(x), 0.55)), egui::StrokeKind::Inside);
            draw::text(p, img.center(), Align2::CENTER_CENTER, s(&x["plat"]), Face::Orb700, 10.0, common::acc_of(x), 0.12);
        }
        let tx = img.right() + 12.0;
        let mut ty = r.center().y - text_h(&name) / 2.0;
        let sub = format!("MISSION {} · {}", s(&x["mission"]), s(&x["code"]));
        draw::text(p, Pos2::new(tx, ty + 7.6), Align2::LEFT_CENTER, &sub, Face::Raj600, 12.0, theme::DIM, 0.14);
        ty += 15.3 + 2.0;
        let nh = name.size().y;
        p.galley(Pos2::new(tx, ty), name, theme::TXT);
        ty += nh + 2.0 + 9.0;
        let (label, col) = common::status_badge(x);
        let a = if x["running"] == true { blink } else { 1.0 };
        let dot = Pos2::new(tx + 4.0, ty);
        if x["status"] == "playable" || x["status"] == "dev" || x["running"] == true {
            soft_circle(p, dot, 4.0, 6.0, alpha(col, a));
            p.circle_filled(dot, 4.0, alpha(col, a));
        } else {
            p.circle_stroke(dot, 3.25, Stroke::new(1.5, col));
        }
        draw::text(p, Pos2::new(tx + 14.0, ty), Align2::LEFT_CENTER, &label, Face::Raj700, 12.0, col, 0.16);
    }
}
