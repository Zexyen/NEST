//! COLLECTION, the main launcher (`#s-coll`): era-grouped title list on the left, hero art
//! in the middle, and the selected title's info column and actions on the right.

use crate::{api, assets};
use crate::gui::audio::Sfx;
use crate::gui::chrome::{self, Hint};
use crate::gui::draw::{self, bezier, Btn, PromptMode};
use crate::gui::input::{InputKind, Nav};
use crate::gui::screens::common::{self, acc_of, brighten, era_of, primary_action_for, readiness_line, s, status_badge, CtaStyle, Primary};
use crate::gui::theme::{alpha, font, hex, parse_hex, rgba, Face};
use crate::gui::{NestApp, Screen, Stage};
use eframe::egui::{
    self, epaint::Mesh, text::LayoutJob, Align, Align2, Color32, ColorImage, Context, Painter, Pos2, Rect, Sense, Shape, Stroke,
    TextFormat, TextureHandle, TextureOptions, Ui, Vec2,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

/// Controller/keyboard focus target in the right-hand actions column.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ActionFocus {
    Primary,
    Update,
    Briefing,
    Settings,
    Mods,
}

#[derive(Default)]
pub struct State {
    /// `lastHeroKey`: `id:cover` of the hero on screen; a change replays `heroIn` once the
    /// new cover has loaded.
    hero_key: String,
    hero_since: Option<Instant>,
    /// Blurred backdrop currently shown, the one it is fading from and since when (`.bg`
    /// background-image transition).
    shown_bg: Option<TextureHandle>,
    prev_bg: Option<TextureHandle>,
    bg_since: Option<Instant>,
    /// Row slide (`.row.sel` transform transition): the row that lost selection and when.
    last_sel: Option<usize>,
    prev_sel: Option<usize>,
    sel_since: Option<Instant>,
    /// Focused button in the right-hand Launch & Mission Briefing area (`None` = title list).
    pub action_focus: Option<ActionFocus>,
    /// Vertical scroll offset for the era-grouped title list when it exceeds the viewport.
    scroll: f32,
    /// Last `sel_idx` that was auto-scrolled into view.
    scrolled_sel: Option<usize>,
    /// Outlined-text textures (`-webkit-text-stroke`) by face/size/scale/text.
    outlines: HashMap<String, (TextureHandle, Vec2)>,
}

const INK: Color32 = hex(0x02050c);
const WASH: (u8, u8, u8) = (3, 6, 14);
/// Rajdhani's `line-height: normal`, as a multiple of the font size.
const RAJ_LH: f32 = 1.276;

pub fn show(app: &mut NestApp, ui: &mut Ui, stage: &Stage) {
    let Some(t) = app.titles().get(app.sel_idx).cloned() else {
        chrome::topbar(app, ui, stage, crate::gui::theme::ACC);
        return;
    };
    let ctx = ui.ctx().clone();
    let p = ui.painter().clone();
    let acc = acc_of(&t);
    let now = Instant::now();
    track_selection(app, &t, now);

    p.rect_filled(stage.rect, 0.0, crate::gui::theme::NAVY);
    backdrop(app, &ctx, &p, stage, &t, now);
    wash(&p, stage);
    hero(app, &ctx, &p, stage, &t, acc, now);
    let scrim_w = stage.pad_x + stage.info_w + 150.0;
    draw::gradient(&p, stage.r(stage.w - scrim_w, 0.0, scrim_w, stage.h), false, &[(0.0, Color32::TRANSPARENT), (0.4, rgba(WASH.0, WASH.1, WASH.2, 0.55)), (1.0, rgba(WASH.0, WASH.1, WASH.2, 0.86))]);

    // `.water` (code) and `.year`: outlined display text behind the info column.
    let right = stage.rect.min.x + stage.w;
    let water = s(&t["code"]).to_string();
    outline_text(app, &ctx, &p, Pos2::new(right - stage.pad_x + 8.0 - 0.06 * 64.0, stage.rect.min.y + stage.h - 70.0 + 8.0), Align2::RIGHT_BOTTOM, &water, Face::Orb900, 64.0, 0.06, rgba(255, 255, 255, 0.16));
    let year = t["year"].to_string();
    outline_text(app, &ctx, &p, Pos2::new(right - stage.pad_x - 8.0 - 0.06 * 84.0, stage.rect.min.y + 92.0), Align2::RIGHT_TOP, &year, Face::Raj700, 84.0, 0.06, alpha(acc, 0.5));

    list(app, ui, &p, stage, acc, now);
    let prim = primary_action_for(&t);
    let has_primary = prim.0 != Primary::Disabled;
    let has_update = has_update_cta(&t);
    let active_focus = if app.top_focus.is_none() && !app.disc_modal {
        app.st.coll.action_focus.map(|f| resolve_action_focus(f, has_primary, has_update))
    } else {
        None
    };
    info(app, ui, &p, stage, &t, acc, &prim, active_focus, now);

    chrome::topbar(app, ui, stage, acc);
    let primary_label = match prim.0 {
        Primary::Play => "Launch",
        Primary::Install => "Download",
        Primary::Disc => "Select Disc",
        _ => "Select",
    };
    let a_label = match active_focus {
        Some(ActionFocus::Update) => "Update",
        Some(ActionFocus::Briefing) => "Briefing",
        Some(ActionFocus::Settings) => "Settings",
        Some(ActionFocus::Mods) => "Mods",
        _ => primary_label,
    };
    let b_label = if active_focus.is_some() { "List" } else { "Title" };
    let hints = [
        Hint::new(Btn::A, a_label),
        Hint::new(Btn::X, "Briefing"),
        Hint::new(Btn::Lb, ""),
        Hint::new(Btn::Rb, "Era"),
        Hint::new(Btn::Menu, "Menu"),
        Hint::new(Btn::B, b_label).right(),
    ];
    match chrome::hints(app, ui, stage, &hints) {
        Some(0) => activate_action(app, active_focus.unwrap_or(ActionFocus::Primary)),
        Some(1) => app.go(Screen::Mis),
        Some(2) => common::jump_era(app, -1),
        Some(3) => common::jump_era(app, 1),
        Some(4) => chrome::open_top_menu(app),
        Some(5) => {
            if active_focus.is_some() {
                app.st.coll.action_focus = None;
                app.sfx(Sfx::Back);
            } else {
                app.go(Screen::Title);
            }
        }
        _ => {}
    }
}

fn has_update_cta(t: &Value) -> bool {
    t["installed"] == true && t["download"]["update_available"] == true && t["download"]["busy"] != true
}

fn first_action_focus(has_primary: bool, has_update: bool) -> ActionFocus {
    if has_primary {
        ActionFocus::Primary
    } else if has_update {
        ActionFocus::Update
    } else {
        ActionFocus::Briefing
    }
}

fn resolve_action_focus(focus: ActionFocus, has_primary: bool, has_update: bool) -> ActionFocus {
    match focus {
        ActionFocus::Primary if !has_primary => first_action_focus(false, has_update),
        ActionFocus::Update if !has_update => first_action_focus(has_primary, false),
        _ => focus,
    }
}

/// Move focus within the right-hand actions column; `None` returns focus to the title list.
fn step_action_focus(cur: ActionFocus, a: Nav, has_primary: bool, has_update: bool) -> Option<ActionFocus> {
    match a {
        Nav::Left => match cur {
            ActionFocus::Mods => Some(ActionFocus::Settings),
            _ => None,
        },
        Nav::Right => match cur {
            ActionFocus::Settings => Some(ActionFocus::Mods),
            _ => Some(cur),
        },
        Nav::Down => Some(match cur {
            ActionFocus::Primary => if has_update { ActionFocus::Update } else { ActionFocus::Briefing },
            ActionFocus::Update => ActionFocus::Briefing,
            ActionFocus::Briefing => ActionFocus::Settings,
            ActionFocus::Settings | ActionFocus::Mods => cur,
        }),
        Nav::Up => Some(match cur {
            ActionFocus::Settings | ActionFocus::Mods => ActionFocus::Briefing,
            ActionFocus::Briefing => {
                if has_update {
                    ActionFocus::Update
                } else if has_primary {
                    ActionFocus::Primary
                } else {
                    ActionFocus::Briefing
                }
            }
            ActionFocus::Update => if has_primary { ActionFocus::Primary } else { ActionFocus::Update },
            ActionFocus::Primary => ActionFocus::Primary,
        }),
        _ => Some(cur),
    }
}

fn activate_action(app: &mut NestApp, action: ActionFocus) {
    match action {
        ActionFocus::Primary => {
            let kind = primary_action_for(app.cur()).0;
            common::run_primary(app, kind);
        }
        ActionFocus::Update => {
            let t = app.cur().clone();
            let name = s(&t["release"]["app_name"]).to_string();
            app.sfx(Sfx::Confirm);
            app.toast(&format!("Downloading {name}..."), false);
            app.api("game/install", json!({ "game": s(&t["id"]) }));
        }
        ActionFocus::Briefing => app.go(Screen::Mis),
        ActionFocus::Settings => {
            app.set_scope = common::scope_for_cur(app);
            app.go(Screen::Settings);
        }
        ActionFocus::Mods => {
            app.set_scope = common::scope_for_cur(app);
            app.go(Screen::Mods);
        }
    }
}

/// handleNav's `coll` branch.
pub fn nav(app: &mut NestApp, a: Nav) {
    let n = app.titles().len();
    if n == 0 {
        return;
    }
    let has_primary = primary_action_for(app.cur()).0 != Primary::Disabled;
    let has_update = has_update_cta(app.cur());
    if let Some(raw) = app.st.coll.action_focus {
        let focus = resolve_action_focus(raw, has_primary, has_update);
        match a {
            Nav::Up | Nav::Down | Nav::Left | Nav::Right => {
                let next = step_action_focus(focus, a, has_primary, has_update);
                if next != Some(focus) {
                    app.st.coll.action_focus = next;
                    app.sfx(Sfx::Move);
                }
            }
            Nav::Select => activate_action(app, focus),
            Nav::Back => {
                app.st.coll.action_focus = None;
                app.sfx(Sfx::Back);
            }
            Nav::Briefing => app.go(Screen::Mis),
            Nav::Lb => {
                app.st.coll.action_focus = None;
                common::jump_era(app, -1);
            }
            Nav::Rb => {
                app.st.coll.action_focus = None;
                common::jump_era(app, 1);
            }
            _ => {}
        }
        return;
    }
    match a {
        Nav::Down => {
            app.sel_idx = (app.sel_idx + 1) % n;
            app.sfx(Sfx::Move);
        }
        Nav::Up => {
            app.sel_idx = (app.sel_idx + n - 1) % n;
            app.sfx(Sfx::Move);
        }
        Nav::Right => {
            app.st.coll.action_focus = Some(first_action_focus(has_primary, has_update));
            app.sfx(Sfx::Move);
        }
        Nav::Left => {}
        Nav::Lb => common::jump_era(app, -1),
        Nav::Rb => common::jump_era(app, 1),
        Nav::Select => activate_action(app, ActionFocus::Primary),
        Nav::Briefing => app.go(Screen::Mis),
        Nav::Back => app.go(Screen::Title),
        _ => {}
    }
}

/// Notice selection and hero changes, whoever made them (nav, clicks, `jumpEra`).
fn track_selection(app: &mut NestApp, t: &Value, now: Instant) {
    let st = &mut app.st.coll;
    if st.last_sel != Some(app.sel_idx) {
        if st.last_sel.is_some() {
            st.prev_sel = st.last_sel;
            st.sel_since = Some(now);
            st.action_focus = None;
        }
        st.last_sel = Some(app.sel_idx);
    }
    let key = format!("{}:{}", s(&t["id"]), s(&t["cover_url"]));
    if key != st.hero_key {
        st.hero_key = key;
        st.hero_since = None;
    }
}

// ---------------------------------------------------------------- background & hero

/// `.bg`: the cover, blurred, saturated and darkened, filling the stage (80px overscan, 1.1x).
/// Titles without bundled cover art fall back cleanly to their `cover.bg` palette gradient.
fn backdrop(app: &mut NestApp, ctx: &Context, p: &Painter, stage: &Stage, t: &Value, now: Instant) {
    let url = s(&t["cover_url"]);
    let tex = if url.is_empty() {
        None
    } else {
        let key = format!("coll-bg:{url}");
        let (l, id) = (Arc::clone(&app.l), s(&t["id"]).to_string());
        app.tex.get(ctx, &key, move || blurred_cover(&api::cover_bytes(&l, &id)?))
    };
    let st = &mut app.st.coll;
    if url.is_empty() {
        if st.shown_bg.is_some() {
            st.prev_bg = st.shown_bg.take();
            st.bg_since = Some(now);
        }
    } else if let Some(tex) = tex.filter(|t| st.shown_bg.as_ref().map(|s| s.id()) != Some(t.id())) {
        st.prev_bg = st.shown_bg.replace(tex);
        st.bg_since = Some(now);
    }
    let (bg0, bg1) = cover_bg_colors(t);
    draw::gradient(p, stage.rect, true, &[(0.0, bg0), (1.0, bg1)]);

    let rect = stage.rect.expand(80.0);
    let rect = Rect::from_center_size(rect.center(), rect.size() * 1.1);
    let k = st.bg_since.map_or(1.0, |at| ease(now.duration_since(at).as_secs_f32() / 0.35));
    if let Some(prev) = st.prev_bg.as_ref().filter(|_| k < 1.0) {
        let tint = if st.shown_bg.is_none() { Color32::WHITE.gamma_multiply(1.0 - k) } else { Color32::WHITE };
        draw::image_cover(p, prev, rect, 0.5, 0.5, tint);
    }
    if let Some(cur) = &st.shown_bg {
        draw::image_cover(p, cur, rect, 0.5, 0.5, Color32::WHITE.gamma_multiply(k));
    }
    if k < 1.0 {
        ctx.request_repaint();
    }
}

fn cover_bg_colors(t: &Value) -> (Color32, Color32) {
    let bg = t["cover"]["bg"].as_array();
    let c0 = bg.and_then(|a| a.first()).and_then(|v| v.as_str()).map(parse_hex).unwrap_or(hex(0x060b18));
    let c1 = bg.and_then(|a| a.get(1)).and_then(|v| v.as_str()).map(parse_hex).unwrap_or(hex(0x16243f));
    (c0, c1)
}

/// CSS `filter: blur(46px) saturate(1.5) brightness(.55)`, baked into a small PNG that the GPU
/// stretches (the stretch adds the remaining softness).
fn blurred_cover(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut img = image::load_from_memory(bytes).ok()?.thumbnail(96, 96).blur(2.4).to_rgba8();
    for px in img.pixels_mut() {
        let [r, g, b, a] = px.0.map(f32::from);
        let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        let f = |c: f32| ((lum + (c - lum) * 1.5) * 0.55).clamp(0.0, 255.0) as u8;
        px.0 = [f(r), f(g), f(b), a as u8];
    }
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

/// `.wash`: the dark left-to-right gradient that keeps the list readable.
fn wash(p: &Painter, stage: &Stage) {
    let c = |a: f32| rgba(WASH.0, WASH.1, WASH.2, a);
    let x = |v: f32| (v / stage.w).clamp(0.0, 1.0);
    draw::gradient(p, stage.rect, false, &[(0.0, c(0.97)), (x(stage.hero_left - 44.0), c(0.93)), (x(stage.hero_left + 260.0), c(0.58)), (1.0, c(0.76))]);
}

/// `.hero`: cover art with its fade masks, scanlines and glowing left edge; replays `heroIn`
/// (fade, 1.06x zoom, 24px slide over .6s) when the title or cover changes.
fn hero(app: &mut NestApp, ctx: &Context, p: &Painter, stage: &Stage, t: &Value, acc: Color32, now: Instant) {
    let rect = Rect::from_min_max(stage.at(stage.hero_left, 0.0), stage.at(stage.w - stage.hero_right, stage.h));
    if rect.width() <= 0.0 {
        return;
    }
    let mask_x = [(0.0, 1.0), (0.58, 1.0), (0.78, 0.48), (1.0, 0.0)];
    let mask_y = [(0.0, 0.15), (0.12, 1.0), (0.86, 1.0), (1.0, 0.25)];
    let tex = common::cover_tex(app, ctx, t);
    let has_cover_url = !s(&t["cover_url"]).is_empty();
    if tex.is_none() && has_cover_url {
        app.st.coll.hero_since = None;
    }
    if let Some(tex) = tex {
        let since = app.st.coll.hero_since.get_or_insert(now);
        let k = (now.duration_since(*since).as_secs_f32() / 0.6).min(1.0);
        if k < 1.0 {
            ctx.request_repaint();
        }
        let e = bezier(0.2, 0.8, 0.2, 1.0, k);
        let (scale, shift) = (1.06 - 0.06 * e, 24.0 * (1.0 - e));
        let (fx, fy) = draw::parse_focus(t["cover"]["focus"].as_str().unwrap_or("center 30%"));
        let [iw, ih] = tex.resolution().map(|v| v as f32);
        let fit = (rect.width() / iw).max(rect.height() / ih);
        let (vw, vh) = (rect.width() / (iw * fit), rect.height() / (ih * fit));
        let (u0, v0) = ((1.0 - vw) * fx, (1.0 - vh) * fy);
        let c = rect.center();
        let uv = move |pt: Pos2| {
            let q = c + (pt - c - Vec2::new(shift, 0.0)) / scale;
            Pos2::new(u0 + (q.x - rect.min.x) / rect.width() * vw, v0 + (q.y - rect.min.y) / rect.height() * vh)
        };
        let mut mesh = Mesh::with_texture(tex.id());
        grid(&mut mesh, rect, &mask_x, &mask_y, Color32::WHITE.gamma_multiply(e), Some(&uv));
        p.add(Shape::mesh(mesh));
    } else if !has_cover_url {
        // Stylized palette + mission patch backdrop for titles without bundled cover art yet.
        let since = app.st.coll.hero_since.get_or_insert(now);
        let k = (now.duration_since(*since).as_secs_f32() / 0.6).min(1.0);
        if k < 1.0 {
            ctx.request_repaint();
        }
        let e = bezier(0.2, 0.8, 0.2, 1.0, k);
        let (_, bg1) = cover_bg_colors(t);
        let mut mesh = Mesh::default();
        grid(&mut mesh, rect, &mask_x, &mask_y, alpha(bg1, 0.85 * e), None);
        grid(&mut mesh, rect, &mask_x, &[(0.0, 0.0), (0.5, 0.22), (1.0, 0.0)], alpha(acc, e), None);
        p.add(Shape::mesh(mesh));
        if let Some((pk, bytes)) = t["patch"].as_str().and_then(assets::bundled_patch) {
            if let Some(ptex) = app.tex.get_static(ctx, pk, bytes) {
                let shift = 18.0 * (1.0 - e);
                let sz = (rect.width() * 0.44).clamp(220.0, 320.0);
                let center = Pos2::new(rect.min.x + rect.width() * 0.36 + shift, rect.center().y - 10.0);
                let pr = Rect::from_center_size(center, Vec2::splat(sz));
                for i in (1..=6).rev() {
                    let r = i as f32 / 6.0;
                    p.circle_filled(center, sz * 0.38 + 44.0 * r, alpha(acc, (1.0 - r) * 0.10 * e));
                }
                draw::image_contain(p, &ptex, pr, Color32::WHITE.gamma_multiply(0.92 * e));
            }
        }
    }
    // `.scan`: 1px dark line every 3px, under the same masks.
    let mut mesh = Mesh::default();
    let mut y = 0.0;
    while y < stage.h {
        let line = Rect::from_min_max(Pos2::new(rect.min.x, stage.rect.min.y + y), Pos2::new(rect.max.x, stage.rect.min.y + y + 1.0));
        let fy = stop_at(&mask_y, y / stage.h);
        grid(&mut mesh, line, &mask_x, &[(0.0, fy), (1.0, fy)], rgba(0, 0, 0, 0.18), None);
        y += 3.0;
    }
    p.add(Shape::mesh(mesh));
    // `.edge`: 2px accent line with a glow that the hero's mask clips to its right side.
    let fade = [(0.0, 0.0), (0.14, 1.0), (0.86, 1.0), (1.0, 0.0)];
    let mut mesh = Mesh::default();
    grid(&mut mesh, Rect::from_min_size(rect.min, Vec2::new(18.0, rect.height())), &[(0.0, 0.3), (1.0, 0.0)], &fade, acc, None);
    grid(&mut mesh, Rect::from_min_size(rect.min, Vec2::new(2.0, rect.height())), &[(0.0, 1.0), (1.0, 1.0)], &fade, acc, None);
    p.add(Shape::mesh(mesh));
}

/// Append a quad grid over `rect` whose vertex alpha is the product of the x and y stops
/// (`(t, factor)` pairs, `t` 0..1): CSS gradients and `mask-image` on an image or a color.
fn grid(mesh: &mut Mesh, rect: Rect, xs: &[(f32, f32)], ys: &[(f32, f32)], color: Color32, uv: Option<&dyn Fn(Pos2) -> Pos2>) {
    let base = mesh.vertices.len() as u32;
    for &(ty, fy) in ys {
        for &(tx, fx) in xs {
            let pos = Pos2::new(egui::lerp(rect.left()..=rect.right(), tx), egui::lerp(rect.top()..=rect.bottom(), ty));
            let uv = uv.map_or(egui::epaint::WHITE_UV, |f| f(pos));
            mesh.vertices.push(egui::epaint::Vertex { pos, uv, color: color.gamma_multiply(fx * fy) });
        }
    }
    let w = xs.len() as u32;
    for j in 0..ys.len() as u32 - 1 {
        for i in 0..w - 1 {
            let k = base + j * w + i;
            mesh.add_triangle(k, k + 1, k + w);
            mesh.add_triangle(k + 1, k + w + 1, k + w);
        }
    }
}

/// Value of a piecewise-linear stop list at `t`.
fn stop_at(stops: &[(f32, f32)], t: f32) -> f32 {
    let i = stops.iter().position(|&(st, _)| st >= t).unwrap_or(stops.len() - 1);
    if i == 0 {
        return stops[0].1;
    }
    let ((t0, a), (t1, b)) = (stops[i - 1], stops[i]);
    a + (b - a) * ((t - t0) / (t1 - t0)).clamp(0.0, 1.0)
}

/// CSS `ease`.
fn ease(t: f32) -> f32 {
    bezier(0.25, 0.1, 0.25, 1.0, t.clamp(0.0, 1.0))
}

/// Text drawn as a 1px outline (`color: transparent; -webkit-text-stroke: 1px`). egui can't
/// stroke glyphs, so the glyph coverage is copied out of the font atlas and edge-detected
/// into a texture once per text.
#[allow(clippy::too_many_arguments)]
fn outline_text(app: &mut NestApp, ctx: &Context, p: &Painter, pos: Pos2, anchor: Align2, text: &str, face: Face, size: f32, spacing: f32, color: Color32) {
    let ppp = ctx.pixels_per_point();
    let pad = 2usize;
    let key = format!("{face:?}|{size}|{ppp}|{text}");
    let st = &mut app.st.coll;
    if !st.outlines.contains_key(&key) {
        let g = draw::galley(p, text, font(face, size), Color32::WHITE, spacing, None);
        let atlas = ctx.fonts(|f| f.image());
        let (w, h) = ((g.size().x * ppp).ceil() as usize + 2 * pad, (g.size().y * ppp).ceil() as usize + 2 * pad);
        let mut cov = vec![0u8; w * h];
        for row in &g.rows {
            for q in row.visuals.mesh.vertices[row.visuals.glyph_vertex_range.clone()].as_chunks::<4>().0 {
                let (pmin, umin, umax) = q.iter().fold((Pos2::new(f32::MAX, f32::MAX), Pos2::new(f32::MAX, f32::MAX), Pos2::ZERO), |(pm, um, ux), v| (pm.min(v.pos), um.min(v.uv), ux.max(v.uv)));
                let ox = ((row.pos.x + pmin.x) * ppp).round() as i64 + pad as i64;
                let oy = ((row.pos.y + pmin.y) * ppp).round() as i64 + pad as i64;
                for v in umin.y as usize..umax.y as usize {
                    for u in umin.x as usize..umax.x as usize {
                        let (x, y) = (ox + (u - umin.x as usize) as i64, oy + (v - umin.y as usize) as i64);
                        if (0..w as i64).contains(&x) && (0..h as i64).contains(&y) {
                            let i = y as usize * w + x as usize;
                            cov[i] = cov[i].max(atlas[(u, v)].a());
                        }
                    }
                }
            }
        }
        // Outline = 1px dilation minus the glyph itself.
        let px: Vec<Color32> = (0..w * h)
            .map(|i| {
                let (x, y) = (i % w, i / w);
                let mut m = 0u8;
                for yy in y.saturating_sub(1)..(y + 2).min(h) {
                    for xx in x.saturating_sub(1)..(x + 2).min(w) {
                        m = m.max(cov[yy * w + xx]);
                    }
                }
                Color32::from_white_alpha(m.saturating_sub(cov[i]))
            })
            .collect();
        let tex = ctx.load_texture(key.clone(), ColorImage::new([w, h], px), TextureOptions::NEAREST);
        // Textures rendered for another zoom are stale (window resizes would pile them up).
        st.outlines.retain(|k, _| k.contains(&format!("|{ppp}|")));
        st.outlines.insert(key.clone(), (tex, g.size()));
    }
    let (tex, gsize) = &st.outlines[&key];
    // Anchor like a CSS box, which includes the trailing letter spacing egui leaves out.
    let r = anchor.anchor_size(pos, Vec2::new(gsize.x + spacing * size, gsize.y));
    let min = (r.min.to_vec2() * ppp).round() / ppp - Vec2::splat(pad as f32 / ppp);
    let size_pts = Vec2::new(tex.resolution()[0] as f32, tex.resolution()[1] as f32) / ppp;
    p.image(tex.id(), Rect::from_min_size(min.to_pos2(), size_pts), Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), color);
}

// ---------------------------------------------------------------- title list

/// `.list`: scrollable era headers and one row per title. Hovering a row selects it.
fn list(app: &mut NestApp, ui: &mut Ui, p: &Painter, stage: &Stage, acc: Color32, now: Instant) {
    let left = stage.rect.min.x + stage.pad_x;
    let width = stage.list_w - 16.0;
    let view_top = stage.rect.min.y + 86.0;
    let view_bottom = stage.rect.min.y + stage.h - 60.0;
    let view = Rect::from_min_max(Pos2::new(left - 6.0, view_top), Pos2::new(left + width + 18.0, view_bottom));
    let eras = app.s["eras"].as_array().cloned().unwrap_or_default();
    let titles = app.titles().to_vec();
    let eh = 12.0 * RAJ_LH;
    let row_h = 37.0;

    struct EraLayout {
        ei: usize,
        y: f32,
        rows: Vec<(usize, f32)>,
    }

    // Precompute vertical positions so we can compute max scroll and keep `sel_idx` in view.
    let mut era_layouts: Vec<EraLayout> = Vec::with_capacity(eras.len());
    let mut cy = 4.0f32;
    let mut sel_bounds: Option<(f32, f32)> = None;
    for (ei, e) in eras.iter().enumerate() {
        cy += if ei == 0 { 0.0 } else { 10.0 };
        let era_y = cy;
        cy += eh + 3.0;
        let mut rows = Vec::new();
        for (i, _) in titles.iter().enumerate().filter(|(_, x)| x["era"] == e["key"]) {
            let row_y = cy;
            if i == app.sel_idx {
                let top = if rows.is_empty() { era_y - 4.0 } else { row_y - 6.0 };
                sel_bounds = Some((top.max(0.0), row_y + row_h + 6.0));
            }
            rows.push((i, row_y));
            cy += row_h;
        }
        era_layouts.push(EraLayout { ei, y: era_y, rows });
    }
    let total_h = cy + 4.0;
    let max_scroll = (total_h - view.height()).max(0.0);

    if app.st.coll.scrolled_sel != Some(app.sel_idx) {
        if let Some((top, bottom)) = sel_bounds {
            if top < app.st.coll.scroll {
                app.st.coll.scroll = top;
            } else if bottom > app.st.coll.scroll + view.height() {
                app.st.coll.scroll = bottom - view.height();
            }
        }
        app.st.coll.scrolled_sel = Some(app.sel_idx);
    }

    let can_hover = !app.disc_modal && !super::boot::active(app);
    if max_scroll > 0.0 && can_hover {
        let hovered = ui.input(|i| i.pointer.hover_pos().is_some_and(|pos| view.contains(pos)));
        if hovered {
            let wheel = ui.input(|i| i.smooth_scroll_delta.y);
            if wheel.abs() > 0.0 {
                app.st.coll.scroll -= wheel;
            }
        }
    }
    app.st.coll.scroll = app.st.coll.scroll.clamp(0.0, max_scroll);
    let scroll = app.st.coll.scroll;

    let slide = app.st.coll.sel_since.map_or(1.0, |at| ease(now.duration_since(at).as_secs_f32() / 0.2));
    if slide < 1.0 {
        ui.ctx().request_repaint();
    }
    let moved = ui.input(|i| i.pointer.delta() != Vec2::ZERO);
    let lp = p.with_clip_rect(view.intersect(p.clip_rect()));
    let mut picked = None;

    for EraLayout { ei, y: era_y, rows } in era_layouts {
        let e = &eras[ei];
        let y = view_top + era_y - scroll;
        if y + eh >= view_top - 4.0 && y <= view_bottom + 4.0 {
            let mid = y + eh / 2.0;
            let ea = e["acc"].as_str().map(parse_hex).unwrap_or(acc);
            let name = draw::text(&lp, Pos2::new(left, mid), Align2::LEFT_CENTER, s(&e["name"]), Face::Raj700, 12.0, ea, 0.3);
            let rest = format!("{} · {}", s(&e["plat"]), s(&e["years"]));
            let rest = draw::text(&lp, Pos2::new(name.max.x + 3.6 + 10.0, mid), Align2::LEFT_CENTER, &rest, Face::Raj700, 12.0, hex(0x7f93b0), 0.3);
            let rule = Rect::from_min_max(Pos2::new(rest.max.x + 3.6 + 10.0, mid.round()), Pos2::new(left + width, mid.round() + 1.0));
            if rule.width() > 0.0 {
                draw::gradient(&lp, rule, false, &[(0.0, hex(0x2a3a55)), (1.0, Color32::TRANSPARENT)]);
            }
        }

        for (i, row_y) in rows {
            let x = &titles[i];
            let sel = i == app.sel_idx;
            let row = Rect::from_min_size(Pos2::new(left, view_top + row_y - scroll), Vec2::new(width, row_h));
            let hit_r = row.intersect(view);
            if hit_r.height() <= 1.0 {
                continue;
            }
            let r = common::hit(ui, hit_r, ("coll-row", i));
            if r.clicked() || (moved && can_hover && r.hovered()) {
                picked = Some(i);
            }
            let shift = 12.0
                * if sel {
                    slide
                } else if app.st.coll.prev_sel == Some(i) {
                    1.0 - slide
                } else {
                    0.0
                };
            draw_row(&lp, row.translate(Vec2::new(shift, 0.0)), x, sel, r.hovered(), acc);
        }
    }

    if max_scroll > 0.0 {
        let track = Rect::from_min_max(Pos2::new(left + width + 13.0, view_top + 6.0), Pos2::new(left + width + 16.0, view_bottom - 6.0));
        p.rect_filled(track, 1.5, rgba(255, 255, 255, 0.08));
        let thumb_h = (view.height() / total_h * track.height()).clamp(28.0, track.height());
        let thumb_y = track.top() + (scroll / max_scroll) * (track.height() - thumb_h);
        p.rect_filled(Rect::from_min_size(Pos2::new(track.left(), thumb_y), Vec2::new(track.width(), thumb_h)), 1.5, alpha(acc, 0.55));
    }

    if let Some(i) = picked.filter(|&i| i != app.sel_idx) {
        app.input.kind = InputKind::Keyboard;
        app.sel_idx = i;
        app.sfx(Sfx::Move);
    }
}

/// One `.row`: mission, name, platform chip, year, readiness dot (+ `.sel` bar and chevron).
fn draw_row(p: &Painter, row: Rect, x: &Value, sel: bool, hovered: bool, acc: Color32) {
    let cy = row.center().y;
    if sel {
        p.rect_filled(Rect::from_min_max(Pos2::new(row.min.x, row.min.y + 4.0), Pos2::new(row.min.x + 3.0, row.max.y - 4.0)), 0.0, acc);
        // `:after`: an 8px box with top+right borders rotated 45deg, i.e. a chevron.
        let c = Pos2::new(row.max.x - 4.0 - 4.0, cy);
        let d = 8.0 * std::f32::consts::FRAC_1_SQRT_2 - 1.0;
        p.add(Shape::line(vec![Pos2::new(c.x - d / 2.0 + 1.0, cy - d), Pos2::new(c.x + d / 2.0 + 1.0, cy), Pos2::new(c.x - d / 2.0 + 1.0, cy + d)], Stroke::new(2.0, acc)));
    }
    let m_col = if sel { acc } else { hex(0x5d7090) };
    draw::text(p, Pos2::new(row.min.x + 12.0, cy), Align2::LEFT_CENTER, s(&x["mission"]), Face::Orb700, 12.0, m_col, 0.0);

    let right = row.max.x - 16.0;
    let dot = Pos2::new(right - 4.0, cy);
    if x["running"] == true {
        glow_dot(p, dot, 4.0, crate::gui::theme::ICE, 8.0);
    } else if x["ready"] == true {
        glow_dot(p, dot, 4.0, crate::gui::theme::OK, 8.0);
    } else if x["status"] == "playable" {
        glow_dot(p, dot, 4.0, crate::gui::theme::AMBER, 8.0);
    } else if x["disc"]["status"] == "verified" {
        p.circle_filled(dot, 4.0, hex(0x5fa8ff));
    } else {
        p.circle_stroke(dot, 3.25, Stroke::new(1.5, hex(0x5d7090)));
    }
    let year = x["year"].to_string();
    draw::text(p, Pos2::new(right - 8.0 - 12.0, cy), Align2::RIGHT_CENTER, &year, Face::Raj600, 14.0, hex(0x6d84a3), 0.1);
    let plat = s(&x["plat"]);
    let chip_w = chip_width(p, plat);
    chip(p, Pos2::new(right - 8.0 - 12.0 - 36.0 - 12.0 - chip_w, cy), plat, common::plat_color(plat));

    let name_left = row.min.x + 12.0 + 44.0 + 12.0;
    let avail = right - 8.0 - 12.0 - 36.0 - 12.0 - chip_w - 12.0 - name_left;
    let name = x["short_name"].as_str().filter(|n| !n.is_empty()).or(x["name"].as_str()).unwrap_or("");
    let n_col = if sel {
        Color32::WHITE
    } else if hovered {
        hex(0xeaf3ff)
    } else {
        hex(0xc8d6e8)
    };
    draw::text(p, Pos2::new(name_left, cy), Align2::LEFT_CENTER, &ellipsize(p, name, Face::Raj700, 20.0, 0.04, avail), Face::Raj700, 20.0, n_col, 0.04);
}

/// `text-overflow: ellipsis`.
fn ellipsize(p: &Painter, text: &str, face: Face, size: f32, spacing: f32, max: f32) -> String {
    if draw::text_width(p, text, face, size, spacing) <= max {
        return text.to_string();
    }
    let mut out: String = text.to_string();
    while !out.is_empty() && draw::text_width(p, &format!("{out}…"), face, size, spacing) > max {
        out.pop();
    }
    format!("{out}…")
}

/// A filled dot with a `box-shadow: 0 0 <blur>` glow.
fn glow_dot(p: &Painter, c: Pos2, r: f32, color: Color32, blur: f32) {
    for i in (1..=4).rev() {
        let k = i as f32 / 4.0;
        p.circle_filled(c, r + blur * k * 0.6, alpha(color, 0.16 * (1.0 - k) + 0.04));
    }
    p.circle_filled(c, r, color);
}

/// `.chip` width: Orbitron 700 11px, .12em spacing, 7px side padding, 1px border.
fn chip_width(p: &Painter, text: &str) -> f32 {
    draw::text_width(p, text, Face::Orb700, 11.0, 0.12) + 11.0 * 0.12 + 14.0 + 2.0
}

/// `.chip` with its left edge at `left.x`, centered on `left.y`; returns its width.
fn chip(p: &Painter, left: Pos2, text: &str, color: Color32) -> f32 {
    let w = chip_width(p, text);
    let r = Rect::from_min_size(Pos2::new(left.x, left.y - 9.0), Vec2::new(w, 18.0));
    draw::stroke(p, r, 2.0, 1.0, color);
    draw::text(p, Pos2::new(r.min.x + 8.0, r.min.y + 1.0 + 3.0 + 5.5), Align2::LEFT_CENTER, text, Face::Orb700, 11.0, color, 0.12);
    w
}

// ---------------------------------------------------------------- info column

/// `#coll-info`: mission line, title, code, chips and status, synopsis, readiness, download
/// progress and the action buttons.
#[allow(clippy::too_many_arguments)]
fn info(app: &mut NestApp, ui: &mut Ui, p: &Painter, stage: &Stage, t: &Value, acc: Color32, prim: &(Primary, String, CtaStyle), focus: Option<ActionFocus>, now: Instant) {
    let left = stage.rect.min.x + stage.w - stage.pad_x - stage.info_w;
    let w = stage.info_w;
    let mut y = stage.rect.min.y + stage.info_top;

    let era = era_of(app, s(&t["era"]));
    let mis = format!("MISSION {} · {}", s(&t["mission"]), s(&era["name"])).to_uppercase();
    draw::text(p, Pos2::new(left, y + 13.0 * RAJ_LH / 2.0), Align2::LEFT_CENTER, &mis, Face::Raj700, 13.0, acc, 0.32);
    y += 13.0 * RAJ_LH + 10.0;
    y += para(p, Pos2::new(left, y), w, &s(&t["name"]).to_uppercase(), Face::Orb900, 34.0, Color32::WHITE, 0.04, 34.0 * 1.1).height() + 6.0;
    draw::text(p, Pos2::new(left, y + 20.0 * RAJ_LH / 2.0), Align2::LEFT_CENTER, s(&t["code"]), Face::Raj700, 20.0, hex(0xc4d2e4), 0.42);
    y += 20.0 * RAJ_LH + 16.0;

    // `.meta`: platform chip, year chip, status badge.
    let cy = y + 9.0;
    let mut x = left;
    let plat = s(&t["plat"]);
    x += chip(p, Pos2::new(x, cy), plat, common::plat_color(plat)) + 10.0;
    x += chip(p, Pos2::new(x, cy), &t["year"].to_string(), hex(0x8fa3bd)) + 10.0;
    let (label, col) = status_badge(t);
    let dot = Pos2::new(x + 4.0, cy);
    if t["running"] == true {
        let blink = 1.0 - 0.72 * (1.0 - ((now.duration_since(app.screen_changed).as_secs_f32() / 1.2).fract() * 2.0 - 1.0).abs());
        glow_dot(p, dot, 4.0, alpha(col, blink), 10.0);
        ui.ctx().request_repaint();
    } else if t["status"] == "playable" || t["status"] == "dev" {
        glow_dot(p, dot, 4.0, col, 10.0);
    } else {
        p.circle_stroke(dot, 3.25, Stroke::new(1.5, col));
    }
    draw::text(p, Pos2::new(x + 8.0 + 6.0, cy), Align2::LEFT_CENTER, &label.to_uppercase(), Face::Raj700, 12.0, col, 0.16);
    y += 18.0 + 16.0;

    y += para(p, Pos2::new(left, y), w, s(&t["blurb"]), Face::Raj500, 17.0, hex(0xa9bad0), 0.0, 17.0 * 1.4).height();

    // `.readiness`.
    y += 14.0;
    let (cls, text) = readiness_line(t);
    let (border, color) = match cls {
        "ok" => (hex(0x5cff9d), hex(0xb8ffd6)),
        "warn" => (hex(0xffd23a), hex(0xffeaa0)),
        "bad" => (hex(0xff5a6a), hex(0xffc4cb)),
        _ => (acc, hex(0xcfe0f5)),
    };
    let g = layout(p, &text, Face::Raj600, 14.0, color, 0.06, 14.0 * 1.35, w - 2.0 - 24.0);
    let box_r = Rect::from_min_size(Pos2::new(left, y), Vec2::new(w, g.size().y + 18.0));
    p.rect_filled(box_r, 0.0, rgba(5, 13, 28, 0.72));
    p.rect_filled(Rect::from_min_size(box_r.min, Vec2::new(2.0, box_r.height())), 0.0, border);
    p.galley(Pos2::new(left + 2.0 + 12.0, y + 9.0), g, color);
    y = box_r.max.y;

    // `.progress` while a download runs (indeterminate when the size is unknown).
    let dl = &t["download"];
    if dl["busy"] == true {
        y += 8.0;
        let bar = Rect::from_min_size(Pos2::new(left, y), Vec2::new(w, 5.0));
        p.rect_filled(bar, 0.0, rgba(255, 255, 255, 0.12));
        let total = dl["total"].as_f64().unwrap_or(0.0);
        let fill = if total > 0.0 {
            let pct = (100.0 * dl["downloaded"].as_f64().unwrap_or(0.0) / total).round().min(100.0) as f32;
            Rect::from_min_size(bar.min, Vec2::new(w * pct / 100.0, 5.0))
        } else {
            let k = ease_in_out((now.duration_since(app.screen_changed).as_secs_f32() / 1.2).fract());
            let bw = w * 0.35;
            Rect::from_min_size(Pos2::new(left + bw * (-1.1 + 4.3 * k), y), Vec2::new(bw, 5.0)).intersect(bar)
        };
        if fill.width() > 0.0 {
            draw::glow(p, fill, alpha(acc, 0.6), 12.0, 0.0);
            p.rect_filled(fill, 0.0, acc);
        }
        ui.ctx().request_repaint();
        y += 5.0;
    }

    // `.actions`.
    y += 20.0;
    let keyboard = app.prompt_mode() == PromptMode::Keyboard;
    let (kind, label, style) = prim;
    let primary = Rect::from_min_size(Pos2::new(left, y), Vec2::new(w, 56.0));
    let (size, k) = if *kind == Primary::Disabled { (15.0, None) } else { (18.0, Some(if keyboard { "ENTER" } else { "A" })) };
    if cta(ui, primary, label, Look::Solid(*style), size, 22.0, 0.2, k, acc, focus == Some(ActionFocus::Primary)) {
        activate_action(app, ActionFocus::Primary);
    }
    y += 56.0 + 10.0;
    if has_update_cta(t) {
        let r = Rect::from_min_size(Pos2::new(left, y), Vec2::new(w, 44.0));
        if cta(ui, r, &format!("⬇ UPDATE TO v{}", s(&dl["latest_version"])), Look::Solid(CtaStyle::Warn), 14.0, 22.0, 0.2, None, acc, focus == Some(ActionFocus::Update)) {
            activate_action(app, ActionFocus::Update);
        }
        y += 44.0 + 10.0;
    }
    if cta(ui, Rect::from_min_size(Pos2::new(left, y), Vec2::new(w, 44.0)), "MISSION BRIEFING", Look::Ghost, 14.0, 22.0, 0.2, Some("X"), acc, focus == Some(ActionFocus::Briefing)) {
        activate_action(app, ActionFocus::Briefing);
    }
    y += 44.0 + 10.0;
    let half = (w - 10.0) / 2.0;
    let settings = cta(ui, Rect::from_min_size(Pos2::new(left, y), Vec2::new(half, 44.0)), "SETTINGS", Look::Ghost, 13.0, 14.0, 0.14, None, acc, focus == Some(ActionFocus::Settings));
    let mods = cta(ui, Rect::from_min_size(Pos2::new(left + half + 10.0, y), Vec2::new(half, 44.0)), "MODS", Look::Ghost, 13.0, 14.0, 0.14, None, acc, focus == Some(ActionFocus::Mods));
    if settings {
        activate_action(app, ActionFocus::Settings);
    } else if mods {
        activate_action(app, ActionFocus::Mods);
    }
}

/// CSS `ease-in-out`.
fn ease_in_out(t: f32) -> f32 {
    bezier(0.42, 0.0, 0.58, 1.0, t)
}

#[allow(clippy::too_many_arguments)]
fn layout(p: &Painter, text: &str, face: Face, size: f32, color: Color32, spacing: f32, line_h: f32, wrap: f32) -> Arc<egui::Galley> {
    let mut job = LayoutJob::default();
    job.append(text, 0.0, TextFormat { font_id: font(face, size), color, extra_letter_spacing: spacing * size, line_height: Some(line_h), ..Default::default() });
    job.wrap.max_width = wrap;
    job.halign = Align::LEFT;
    p.layout_job(job)
}

/// Wrapped text with an explicit CSS `line-height`; returns the painted rect.
#[allow(clippy::too_many_arguments)]
fn para(p: &Painter, top_left: Pos2, width: f32, text: &str, face: Face, size: f32, color: Color32, spacing: f32, line_h: f32) -> Rect {
    let g = layout(p, text, face, size, color, spacing, line_h, width);
    let r = Rect::from_min_size(top_left, g.size());
    p.galley(top_left, g, color);
    r
}

#[derive(Clone, Copy, PartialEq)]
enum Look {
    Solid(CtaStyle),
    Ghost,
}

/// `.cta` (and `.ghost` / `.dis` / `.warn` / `.live`): a button with its top-right and bottom-left
/// corners cut, the label at `pad` from the left and an optional `.k` key hint on the right.
#[allow(clippy::too_many_arguments)]
fn cta(ui: &mut Ui, rect: Rect, label: &str, look: Look, size: f32, pad: f32, spacing: f32, k: Option<&str>, acc: Color32, focused: bool) -> bool {
    let enabled = look != Look::Solid(CtaStyle::Dis);
    let r = if enabled { common::hit(ui, rect, ("coll-cta", label)) } else { ui.interact(rect, ui.scope_id().with(("coll-cta", label)), Sense::hover()) };
    let focused = enabled && focused;
    let hot = enabled && (r.hovered() || focused);
    let rect = if r.is_pointer_button_down_on() { Rect::from_center_size(rect.center(), rect.size() * 0.99) } else { rect };
    let p = ui.painter();
    let (bg, col) = match look {
        Look::Ghost => (rgba(255, 255, 255, if hot { 0.13 } else { 0.06 }), if hot { Color32::WHITE } else { hex(0xdfe9f6) }),
        Look::Solid(CtaStyle::Dis) => (rgba(255, 255, 255, 0.08), hex(0x7f93b0)),
        Look::Solid(CtaStyle::Live) => (crate::gui::theme::ICE, INK),
        Look::Solid(CtaStyle::Warn) => (crate::gui::theme::AMBER, INK),
        Look::Solid(CtaStyle::Plain) => (acc, INK),
    };
    let bg = if hot && look != Look::Ghost { brighten(bg, 1.12) } else { bg };
    let cut = 16.0;
    if focused {
        draw::glow(p, rect.expand(3.5), alpha(acc, 0.5), 14.0, 0.0);
    }
    draw::poly(p, draw::slanted(rect, cut), bg, Stroke::NONE);
    if look == Look::Ghost {
        // `outline-offset: -1px`, clipped by the cut corners.
        draw::slanted_outline(p, rect, cut, Stroke::new(1.0, if hot { acc } else { rgba(255, 255, 255, 0.18) }));
    }
    draw::text(p, Pos2::new(rect.min.x + pad, rect.center().y), Align2::LEFT_CENTER, label, Face::Orb900, size, col, spacing);
    if let Some(k) = k {
        draw::text(p, Pos2::new(rect.max.x - pad - 0.2 * 12.0, rect.center().y), Align2::RIGHT_CENTER, k, Face::Raj700, 12.0, alpha(col, 0.72), 0.2);
    }
    if focused {
        p.add(Shape::closed_line(draw::slanted(rect.expand(3.5), cut + 1.5), Stroke::new(2.0, acc)));
    }
    enabled && r.clicked()
}

#[cfg(test)]
mod tests {
    use super::{first_action_focus, resolve_action_focus, step_action_focus, stop_at, ActionFocus};
    use crate::gui::draw::bezier;
    use crate::gui::input::Nav;

    #[test]
    fn curves_and_stops() {
        assert!((bezier(0.25, 0.1, 0.25, 1.0, 0.0)).abs() < 1e-3);
        assert!((bezier(0.25, 0.1, 0.25, 1.0, 1.0) - 1.0).abs() < 1e-3);
        assert!((bezier(0.0, 0.0, 1.0, 1.0, 0.3) - 0.3).abs() < 1e-3);
        let mask = [(0.0, 1.0), (0.58, 1.0), (0.78, 0.48), (1.0, 0.0)];
        assert_eq!(stop_at(&mask, 0.3), 1.0);
        assert!((stop_at(&mask, 0.68) - 0.74).abs() < 1e-3);
        assert_eq!(stop_at(&mask, 1.0), 0.0);
    }

    #[test]
    fn action_focus_navigation() {
        // Playable game without update: Primary -> Briefing -> Settings <-> Mods
        assert_eq!(first_action_focus(true, false), ActionFocus::Primary);
        assert_eq!(step_action_focus(ActionFocus::Primary, Nav::Up, true, false), Some(ActionFocus::Primary));
        assert_eq!(step_action_focus(ActionFocus::Primary, Nav::Down, true, false), Some(ActionFocus::Briefing));
        assert_eq!(step_action_focus(ActionFocus::Briefing, Nav::Down, true, false), Some(ActionFocus::Settings));
        assert_eq!(step_action_focus(ActionFocus::Settings, Nav::Right, true, false), Some(ActionFocus::Mods));
        assert_eq!(step_action_focus(ActionFocus::Mods, Nav::Left, true, false), Some(ActionFocus::Settings));
        assert_eq!(step_action_focus(ActionFocus::Settings, Nav::Left, true, false), None);
        assert_eq!(step_action_focus(ActionFocus::Mods, Nav::Up, true, false), Some(ActionFocus::Briefing));
        assert_eq!(step_action_focus(ActionFocus::Briefing, Nav::Up, true, false), Some(ActionFocus::Primary));
        assert_eq!(step_action_focus(ActionFocus::Primary, Nav::Left, true, false), None);
        assert_eq!(step_action_focus(ActionFocus::Briefing, Nav::Left, true, false), None);

        // Playable game with update available: Primary -> Update -> Briefing -> Settings
        assert_eq!(step_action_focus(ActionFocus::Primary, Nav::Down, true, true), Some(ActionFocus::Update));
        assert_eq!(step_action_focus(ActionFocus::Update, Nav::Down, true, true), Some(ActionFocus::Briefing));
        assert_eq!(step_action_focus(ActionFocus::Briefing, Nav::Up, true, true), Some(ActionFocus::Update));
        assert_eq!(step_action_focus(ActionFocus::Update, Nav::Up, true, true), Some(ActionFocus::Primary));
        assert_eq!(step_action_focus(ActionFocus::Update, Nav::Left, true, true), None);

        // Disabled primary (not yet recompiled): skips straight to Briefing
        assert_eq!(first_action_focus(false, false), ActionFocus::Briefing);
        assert_eq!(step_action_focus(ActionFocus::Briefing, Nav::Up, false, false), Some(ActionFocus::Briefing));
        assert_eq!(resolve_action_focus(ActionFocus::Primary, false, false), ActionFocus::Briefing);
        assert_eq!(resolve_action_focus(ActionFocus::Update, true, false), ActionFocus::Primary);
    }
}
