//! Title (attract) screen (`#s-title` / `renderTitle`): a tilted wall of scrolling covers
//! behind the NEST PROGRAM emblem, the era chips and a pulsing PRESS START.

use super::boot::{css_text, css_width};
use crate::gui::draw::{bezier, radial};
use super::common;
use crate::gui::draw;
use crate::gui::theme::{font, hex, parse_hex, rgba, Face};
use crate::gui::{NestApp, Screen, Stage};
use eframe::egui::{epaint::Mesh, epaint::TextShape, emath::Rot2, Align2, Color32, Painter, Pos2, Rect, Shape, Ui, Vec2};
use std::f32::consts::PI;
use std::time::Instant;

#[derive(Default)]
pub struct State {
    /// When the wall was built (its scroll animations run from here).
    start: Option<Instant>,
}

const EMBLEM: f32 = 230.0;
const COLS: usize = 18;
const COVER_W: f32 = 210.0;
const COVER_H: f32 = 296.0;
const GAP: f32 = 22.0;

pub fn show(app: &mut NestApp, ui: &mut Ui, stage: &Stage) {
    let t = app.st.title.start.get_or_insert_with(Instant::now).elapsed().as_secs_f32();
    ui.ctx().request_repaint();
    let p = ui.painter().clone();
    let (w, h) = (stage.w, stage.h);
    p.rect_filled(stage.rect, 0.0, hex(0x02050c));

    wall(app, ui, stage, t);
    radial(&p, stage.rect.center(), w * 0.52, h * 0.6, &[(0.0, rgba(2, 5, 12, 0.94)), (0.45, rgba(2, 5, 12, 0.84)), (1.0, rgba(2, 5, 12, 0.35))]);
    draw::gradient(&p, stage.r(0.0, h - 160.0, w, 160.0), true, &[(0.0, Color32::TRANSPARENT), (0.8, hex(0x02050c))]);

    // The centered column: emblem, h1, era chips, PRESS START.
    let h1 = draw::galley(&p, "NEST PROGRAM", font(Face::Orb900, 92.0), Color32::WHITE, 0.14, None);
    let chip_h = draw::galley(&p, "X", font(Face::Raj700, 13.0), Color32::WHITE, 0.0, None).size().y + 14.0;
    let press_h = draw::galley(&p, "X", font(Face::Orb900, 20.0), Color32::WHITE, 0.0, None).size().y;
    let total = EMBLEM + 22.0 + h1.size().y + 34.0 + chip_h + 64.0 + press_h;
    let cx = w / 2.0;
    let mut y = (h - total) / 2.0;

    let ec = stage.at(cx, y + EMBLEM / 2.0);
    common::emblem(&p, ec, EMBLEM, &app.s["eras"]);
    ring_text(&p, ec, "NEST PROGRAM", 0.02, Color32::WHITE);
    ring_text(&p, ec, "ARMORED CORE", 0.52, hex(0xffd23a));
    y += EMBLEM + 22.0;

    heading(&p, stage.at(cx - (h1.size().x + 92.0 * 0.14) / 2.0, y), &h1);
    y += h1.size().y + 34.0;

    eras(app, &p, stage.at(cx, y), chip_h);
    y += chip_h + 64.0;

    let ph = (t / 1.6).fract() * 2.0;
    let ease = |x: f32| bezier(0.42, 0.0, 0.58, 1.0, x);
    let blink = if ph < 1.0 { 1.0 - 0.72 * ease(ph) } else { 0.28 + 0.72 * ease(ph - 1.0) };
    css_text(&p, stage.at(cx, y), Align2::CENTER_TOP, "PRESS START", Face::Orb900, 20.0, rgba(255, 255, 255, blink), 0.5, None);

    let foot = hex(0x6d84a3);
    css_text(&p, stage.at(stage.pad_x, h - 26.0), Align2::LEFT_BOTTOM, &foot_meta(app), Face::Raj600, 13.0, foot, 0.24, None);
    css_text(&p, stage.at(w - stage.pad_x, h - 26.0), Align2::RIGHT_BOTTOM, "RECOMPILED · NATIVE · YOURS TO DUMP", Face::Raj600, 13.0, foot, 0.24, None);

    if common::hit(ui, stage.rect, "title").clicked() {
        app.go(Screen::Coll);
    }
}

/// 18 columns of covers on a wall rotated -14°, alternately scrolling up and down.
fn wall(app: &mut NestApp, ui: &Ui, stage: &Stage, t: f32) {
    let titles = app.titles().to_vec();
    let n = titles.len();
    if n == 0 {
        return;
    }
    let ctx = ui.ctx().clone();
    let p = ui.painter();
    let center = stage.rect.center();
    let rot = Rot2::from_angle((-14f32).to_radians());
    let (ww, wh) = ((stage.w + 900.0).max(2400.0), (stage.h + 900.0).max(2000.0));
    let pitch = COVER_H + GAP;
    let half = n as f32 * pitch;
    for c in 0..COLS {
        let phase = (t / (70.0 + c as f32 * 6.0)).fract();
        let scroll = -half * if c % 2 == 1 { 1.0 - phase } else { phase };
        let x = center.x - ww / 2.0 + c as f32 * (COVER_W + GAP);
        for k in 0..2 * n {
            let r = Rect::from_min_size(Pos2::new(x, center.y - wh / 2.0 + scroll + k as f32 * pitch), Vec2::new(COVER_W, COVER_H));
            let corners = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom()].map(|q| center + rot * (q - center));
            if !Rect::from_points(&corners).intersects(stage.rect) {
                continue;
            }
            let title = &titles[(k % n * 3 + c * 5) % n];
            let Some(tex) = common::cover_tex(app, &ctx, title) else { continue };
            let mut mesh = Mesh::with_texture(tex.id());
            mesh.add_rect_with_uv(r, cover_uv(tex.resolution_vec2(), 0.3), Color32::WHITE);
            mesh.rotate(rot, center);
            p.add(Shape::mesh(mesh));
        }
    }
}

/// UV rect for `object-fit: cover` on a 210x296 box at `object-position: center <fy>`.
fn cover_uv(img: Vec2, fy: f32) -> Rect {
    let scale = (COVER_W / img.x).max(COVER_H / img.y);
    let (vw, vh) = (COVER_W / (img.x * scale), COVER_H / (img.y * scale));
    let (u0, v0) = ((1.0 - vw) * 0.5, (1.0 - vh) * fy);
    Rect::from_min_max(Pos2::new(u0, v0), Pos2::new(u0 + vw, v0 + vh))
}

/// The emblem lettering on its `textPath`: a circle of radius ring-20 that starts at the
/// left and runs clockwise over the top; `start` is the SVG startOffset (fraction of it).
fn ring_text(p: &Painter, c: Pos2, s: &str, start: f32, color: Color32) {
    let radius = EMBLEM / 2.0 - 6.0 - 20.0;
    let (size, spacing) = (EMBLEM * 0.065, EMBLEM * 0.02);
    let mut dist = start * 2.0 * PI * radius;
    for ch in s.chars() {
        let g = draw::galley(p, &ch.to_string(), font(Face::Orb900, size), color, 0.0, None);
        let adv = g.size().x;
        let base = g.rows.first().and_then(|r| r.row.glyphs.first().map(|gl| r.pos.y + gl.pos.y)).unwrap_or(size);
        let phi = PI + (dist + adv / 2.0) / radius;
        let angle = phi + PI / 2.0;
        let on_path = c + Vec2::angled(phi) * radius;
        let pos = on_path + Rot2::from_angle(angle) * Vec2::new(-adv / 2.0, -base);
        p.add(TextShape::new(pos, g, color).with_angle(angle));
        dist += adv + spacing;
    }
}

/// The h1: a white → #9fc9ff vertical text gradient with a blue drop-shadow glow.
fn heading(p: &Painter, pos: Pos2, g: &std::sync::Arc<eframe::egui::Galley>) {
    let halo = rgba(63, 180, 255, 0.45 / 16.0);
    for r in [8.0, 16.0] {
        for i in 0..8 {
            p.galley_with_override_text_color(pos + Vec2::angled(i as f32 * PI / 4.0) * r, g.clone(), halo);
        }
    }
    // background-clip:text can't be done directly, so the text is painted in clipped bands.
    let rect = Rect::from_min_size(pos, g.size());
    let bands = 16;
    for b in 0..bands {
        let (t0, t1) = (b as f32 / bands as f32, (b + 1) as f32 / bands as f32);
        let mid = ((t0 + t1) / 2.0 - 0.3).max(0.0) / 0.7;
        let band = Rect::from_x_y_ranges(rect.x_range(), rect.top() + rect.height() * t0..=rect.top() + rect.height() * t1);
        p.with_clip_rect(band.intersect(p.clip_rect())).galley_with_override_text_color(pos, g.clone(), common::lerp_color(Color32::WHITE, hex(0x9fc9ff), mid));
    }
}

fn eras(app: &NestApp, p: &Painter, top_center: Pos2, chip_h: f32) {
    let list = app.s["eras"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let chips: Vec<(String, Color32, f32)> = list
        .iter()
        .map(|e| {
            let name = common::s(&e["name"]).to_string();
            let w = css_width(p, &name, Face::Raj700, 13.0, 0.24) + 28.0;
            (name, e["acc"].as_str().map(parse_hex).unwrap_or(crate::gui::theme::ACC), w)
        })
        .collect();
    let total: f32 = chips.iter().map(|c| c.2).sum::<f32>() + 10.0 * chips.len().saturating_sub(1) as f32;
    let mut x = top_center.x - total / 2.0;
    for (name, acc, cw) in chips {
        let r = Rect::from_min_size(Pos2::new(x, top_center.y), Vec2::new(cw, chip_h));
        draw::fill(p, r, 2.0, rgba(0, 0, 0, 0.4));
        draw::stroke(p, r, 2.0, 1.0, Color32::from_rgba_unmultiplied(acc.r(), acc.g(), acc.b(), 0x55));
        css_text(p, Pos2::new(r.left() + 14.0, r.center().y), Align2::LEFT_CENTER, &name, Face::Raj700, 13.0, acc, 0.24, None);
        x += cw + 10.0;
    }
}

/// "11 TITLES / PS1 · PS2 · PSP / 1997–2005", from the catalog.
fn foot_meta(app: &NestApp) -> String {
    let titles = app.titles();
    let years: Vec<i64> = titles.iter().filter_map(|t| t["year"].as_i64()).filter(|y| *y != 0).collect();
    let (Some(lo), Some(hi)) = (years.iter().min(), years.iter().max()) else {
        return "11 TITLES / PS1 · PS2 · PSP / 1997–2005".into();
    };
    let mut plats: Vec<&str> = Vec::new();
    for t in titles {
        let pl = common::s(&t["plat"]);
        if !plats.contains(&pl) {
            plats.push(pl);
        }
    }
    format!("{} TITLES / {} / {lo}–{hi}", titles.len(), plats.join(" · "))
}
