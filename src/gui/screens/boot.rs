//! The AC6-style "MAIN SYSTEM / INITIALIZING" startup sequence (`#boot` and the old `Boot`
//! module). It plays once over the collection when NEST opens; a click or any input skips it.

use crate::gui::audio::Sfx;
use crate::gui::draw;
use crate::gui::theme::{font, rgba, Face};
use crate::gui::{NestApp, Stage};
use eframe::egui::{epaint::Mesh, Align2, Color32, CursorIcon, FontId, Painter, Pos2, Rect, Sense, Shape, Stroke, Ui, Vec2};
use std::time::{Duration, Instant};

/// `#boot.done` opacity transition.
const FADE_MS: f32 = 420.0;
/// Timeline (ms): the four check rows switch on, then the ready chime, then the auto finish.
const CHECK_AT: [f32; 4] = [900.0, 1090.0, 1280.0, 1470.0];
const READY_AT: f32 = 1860.0;
const FINISH_AT: f32 = 2420.0;

const LOG_L: [&str; 16] = [
    "0x0040A100  INIT  NEST.KERNEL v1.0",
    "0x0040A140  LOAD  RECOMP.TABLE [PHOBOS]",
    "0x0040A188  LOAD  RECOMP.TABLE [DEIMOS]",
    "0x0040A1C4  SCAN  ISO9660.VD_PRIMARY",
    "0x0040A210  SYNC  PC_SETTINGS.INI :: OK",
    "0x0040A268  BIND  X-AFFOGATO-TOKEN",
    "0x0040A2B0  MOUNT /CATALOG/UNDERCITY [3]",
    "0x0040A2F4  MOUNT /CATALOG/PHOBOS_DEIMOS [2]",
    "0x0040A340  MOUNT /CATALOG/DEEP_LAYER [2]",
    "0x0040A392  MOUNT /CATALOG/OPEN_SKY [4]",
    "0x0040A3D8  CHECK MEMCARD_BRIDGE AC2->AA",
    "0x0040A420  AUDIO WEBAUDIO_CTX 48000HZ",
    "0x0040A474  XFADE CURVE=LINEAR 850MS",
    "0x0040A4C8  INPUT HID.GAMEPAD_POLL 60HZ",
    "0x0040A510  CACHE COVER_ART_PIPELINE OK",
    "0x0040A560  READY MAIN_SYSTEM HANDOFF",
];
const LOG_R: [&str; 16] = [
    "FCS_BUS ...... [LINKED]  0x88F0",
    "DISPLAY_LAT .. [0.8 MS]  60.0HZ",
    "MEM_REGION ... [MAPPED]  1600X900",
    "SHADER_PIPE .. [WARM  ]  OK",
    "DISC_VERIFY .. [SHA256]  IDLE",
    "UNIFIED_PROF . [ACTIVE]  SYNC",
    "AC1_RECOMP ... [SLOT  ]  PS1",
    "AC2_PHOBOS ... [NATIVE]  PS2",
    "AA_DEIMOS .... [NATIVE]  PS2",
    "AC3_LAYER .... [SLOT  ]  PS2",
    "NX_OPENSKY ... [SLOT  ]  PS2",
    "LR_RAVEN ..... [SLOT  ]  PS2",
    "FF_FORMULA ... [SLOT  ]  PSP",
    "NET_RELEASE .. [GITHUB]  STANDBY",
    "HUD_VISOR .... [CALIB ]  100%",
    "COM_LINK ..... [ONLINE]  READY",
];
const CHECKS: [&str; 4] = ["CATALOG INDEX", "RECOMP RUNTIME", "UNIFIED CONFIG", "AUDIO / DISC BUS"];

#[derive(Default)]
pub struct State {
    start: Option<Instant>,
    /// When `finish` ran (the fade-out starts here).
    finish: Option<Instant>,
    gone: bool,
    /// Timeline sounds already played (four steps, then the ready chime).
    fired: usize,
}

pub fn active(app: &NestApp) -> bool {
    !app.st.boot.gone
}

/// User skip (`Boot.finish(true)`): fade out from wherever the sequence is.
pub fn skip(app: &mut NestApp) {
    let b = &mut app.st.boot;
    if b.start.is_none() {
        b.gone = true;
    } else if b.finish.is_none() {
        b.finish = Some(Instant::now());
    }
}

pub fn skip_silently(app: &mut NestApp) {
    app.st.boot.gone = true;
}

/// CSS `cubic-bezier(x1, y1, x2, y2)` at progress `x`.
pub(super) fn bezier(x1: f32, y1: f32, x2: f32, y2: f32, x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    let f = |s: f32, a: f32, b: f32| 3.0 * a * s * (1.0 - s) * (1.0 - s) + 3.0 * b * s * s * (1.0 - s) + s * s * s;
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..24 {
        let m = (lo + hi) / 2.0;
        if f(m, x1, x2) < x {
            lo = m;
        } else {
            hi = m;
        }
    }
    f((lo + hi) / 2.0, y1, y2)
}

fn ease_out(x: f32) -> f32 {
    bezier(0.0, 0.0, 0.58, 1.0, x)
}

/// The springy `cubic-bezier(.2,.8,.2,1)` most boot elements use.
fn snap(x: f32) -> f32 {
    bezier(0.2, 0.8, 0.2, 1.0, x)
}

/// Elliptical radial gradient (CSS `radial-gradient(ellipse rx ry at c, stops)`); `t` in the
/// stops is the fraction of the radius, and the last color carries on past it.
pub(super) fn radial(p: &Painter, c: Pos2, rx: f32, ry: f32, stops: &[(f32, Color32)]) {
    const SEG: u32 = 72;
    let mut rings: Vec<(f32, Color32)> = stops.to_vec();
    if rings[0].0 > 0.0 {
        rings.insert(0, (0.0, rings[0].1));
    }
    rings.push((4.0, rings.last().unwrap().1));
    let mut mesh = Mesh::default();
    for (t, col) in &rings {
        for i in 0..SEG {
            let a = i as f32 / SEG as f32 * std::f32::consts::TAU;
            mesh.colored_vertex(c + Vec2::new(a.cos() * rx * t, a.sin() * ry * t), *col);
        }
    }
    for k in 0..rings.len() as u32 - 1 {
        for i in 0..SEG {
            let (a, b) = (k * SEG + i, k * SEG + (i + 1) % SEG);
            mesh.add_triangle(a, b, a + SEG);
            mesh.add_triangle(b, b + SEG, a + SEG);
        }
    }
    p.add(Shape::mesh(mesh));
}

/// Text placed like a CSS inline box: the box includes the trailing letter spacing (egui only
/// spaces between glyphs), so centered and right-aligned text lands where the old UI put it.
/// `glow` adds a soft halo (CSS `text-shadow: 0 0 <r>px <color>`) drawn as offset copies.
/// Returns the box.
pub(super) fn css_text(p: &Painter, pos: Pos2, anchor: Align2, s: &str, face: Face, size: f32, color: Color32, spacing: f32, glow: Option<(Color32, f32)>) -> Rect {
    let g = draw::galley(p, s, font(face, size), color, spacing, None);
    let rect = anchor.anchor_size(pos, Vec2::new(g.size().x + spacing * size, g.size().y));
    if let Some((glow, r)) = glow {
        let halo = Color32::from_rgba_unmultiplied(glow.r(), glow.g(), glow.b(), glow.a() / 7);
        for k in [0.35, 0.7] {
            for i in 0..8 {
                let off = Vec2::angled(i as f32 * std::f32::consts::FRAC_PI_4) * r * k;
                p.galley_with_override_text_color(rect.min + off, g.clone(), halo);
            }
        }
    }
    p.galley(rect.min, g, color);
    rect
}

/// Width of `css_text`'s box.
pub(super) fn css_width(p: &Painter, s: &str, face: Face, size: f32, spacing: f32) -> f32 {
    draw::galley(p, s, font(face, size), Color32::WHITE, spacing, None).size().x + spacing * size
}

/// Draw text with its baseline at `y` (canvas `fillText`).
fn fill_text(p: &Painter, x: f32, y: f32, s: &str, font_id: FontId, color: Color32) {
    let g = draw::galley(p, s, font_id, color, 0.0, None);
    let base = g.rows.first().and_then(|r| r.row.glyphs.first().map(|gl| r.pos.y + gl.pos.y)).unwrap_or(0.0);
    p.galley(Pos2::new(x, y - base), g, color);
}

pub fn show(app: &mut NestApp, ui: &mut Ui, stage: &Stage) {
    let now = Instant::now();
    let start = *app.st.boot.start.get_or_insert(now);
    let t = (now - start).as_secs_f32() * 1000.0;
    if app.st.boot.finish.is_none() && t >= FINISH_AT {
        app.st.boot.finish = Some(start + Duration::from_millis(FINISH_AT as u64));
    }
    // Timers stop at finish: anything scheduled later never switches on.
    let tf = app.st.boot.finish.map_or(f32::INFINITY, |f| (f - start).as_secs_f32() * 1000.0);
    let fade = app.st.boot.finish.map_or(1.0, |f| 1.0 - ease_out((now - f).as_secs_f32() * 1000.0 / FADE_MS));
    if app.st.boot.finish.is_some_and(|f| (now - f).as_secs_f32() * 1000.0 >= FADE_MS) {
        app.st.boot.gone = true;
        return;
    }
    while app.st.boot.fired < 5 {
        let at = CHECK_AT.get(app.st.boot.fired).copied().unwrap_or(READY_AT);
        if t < at || at > tf {
            break;
        }
        app.st.boot.fired += 1;
        app.sfx(if at == READY_AT { Sfx::BootReady } else { Sfx::BootStep });
    }
    ui.ctx().request_repaint();

    // Progress of the CSS transition that starts at `at` ms and lasts `dur` ms.
    let tr = |at: f32, dur: f32, curve: fn(f32) -> f32| if at <= tf { curve((t - at) / dur) } else { 0.0 };

    if app.st.boot.finish.is_none() {
        let r = ui.interact(stage.rect, ui.scope_id().with("boot"), Sense::click());
        if r.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
    }

    let mut p = ui.painter().clone();
    p.multiply_opacity(fade);
    let (w, h) = (stage.w, stage.h);
    let at = |x: f32, y: f32| stage.at(x, y);

    // Opaque until `.reveal`, which only dims the collection behind it. The old backdrop-filter
    // (saturate .22, brightness .72) has no native equivalent, so a stronger tint stands in.
    let rv = tr(230.0, 850.0, ease_out);
    let lerp = |a: f32, b: f32| a + (b - a) * rv;
    p.rect_filled(stage.rect, 0.0, rgba(lerp(2.0, 4.0) as u8, lerp(5.0, 9.0) as u8, lerp(11.0, 17.0) as u8, lerp(1.0, 0.68)));
    scanlines(&p, stage);
    radial(&p, at(w / 2.0, h / 2.0), w * 0.76, h * 0.74, &[(0.48, Color32::TRANSPARENT), (1.0, rgba(1, 4, 10, 0.78))]);

    com(&p, stage, tr(230.0, 320.0, ease_out));
    wings(&p, stage, t, tr(120.0, 500.0, ease_out));
    minis(&p, stage, tr(380.0, 400.0, ease_out));
    let titles = app.titles().len();
    let n = if titles == 0 { 11 } else { titles };
    let ts = t.min(tf) / 1000.0;
    scopes(&p, stage, ts, n, tr(380.0, 450.0, ease_out));
    tags(&p, stage, tr(540.0, 250.0, ease_out));
    center(&p, stage, t, &tr, n);
    gauge(&p, stage, ts, tr(230.0, 300.0, ease_out));
    css_text(&p, at(w - 42.0, h - 26.0), Align2::RIGHT_BOTTOM, "CLICK OR PRESS ANY KEY TO SKIP", Face::Orb700, 11.0, rgba(200, 220, 242, 0.34), 0.22, None);
}

fn scanlines(p: &Painter, stage: &Stage) {
    let r = stage.rect;
    let mut y = r.bottom() - 1.0;
    let line = rgba(190, 220, 255, 0.04);
    while y >= r.top() {
        p.rect_filled(Rect::from_min_max(Pos2::new(r.left(), y), Pos2::new(r.right(), y + 1.0)), 0.0, line);
        y -= 3.0;
    }
    let (dark_top, dark_bot) = (rgba(2, 5, 11, 0.62), rgba(2, 5, 11, 0.72));
    draw::gradient(p, r, true, &[(0.0, dark_top), (0.22, Color32::TRANSPARENT), (0.78, Color32::TRANSPARENT), (1.0, dark_bot)]);
}

fn com(p: &Painter, stage: &Stage, o: f32) {
    if o <= 0.0 {
        return;
    }
    let cx = stage.w / 2.0;
    css_text(p, stage.at(cx, 62.0), Align2::CENTER_TOP, "COM", Face::Orb700, 12.0, rgba(218, 234, 252, 0.65 * o), 0.3, None);
    css_text(p, stage.at(cx, 62.0 + 15.0 + 4.0), Align2::CENTER_TOP, "Main System: Initializing NEST Program.", Face::Raj600, 17.0, rgba(240, 248, 255, 0.94 * o), 0.12, None);
}

/// The scrolling telemetry logs either side (`.b-wing`), faded out at the top and bottom.
fn wings(p: &Painter, stage: &Stage, t: f32, o: f32) {
    if o <= 0.0 {
        return;
    }
    let lh = 10.5 * 1.45;
    let wh = stage.h - 52.0 - 56.0;
    let loop_h = 16.0 * lh;
    let f = FontId::monospace(10.5);
    for (right, lines, period, col) in [(false, &LOG_L, 7500.0, (204, 226, 248, 0.34)), (true, &LOG_R, 6400.0, (186, 214, 244, 0.3))] {
        let x = if right { stage.w - 22.0 } else { 22.0 };
        let rect = Rect::from_min_size(stage.at(if right { x - 270.0 } else { x }, 52.0), Vec2::new(270.0, wh));
        let pc = p.with_clip_rect(rect.intersect(p.clip_rect()));
        // translateY 0 → -50% of the tripled log, i.e. one full copy per period (right runs in reverse).
        let phase = (t / period).fract();
        let off = -(if right { 1.0 - phase } else { phase }) * loop_h * 1.5;
        for i in 0..48 {
            let y = off + i as f32 * lh;
            if y + lh < 0.0 || y > wh {
                continue;
            }
            let m = (y + lh / 2.0) / wh;
            let mask = if m < 0.14 { m / 0.14 * 0.85 } else if m < 0.84 { 0.85 } else { (1.0 - m) / 0.16 * 0.85 };
            let c = rgba(col.0, col.1, col.2, col.3 * mask.max(0.0) * o);
            let g = draw::galley(&pc, lines[i % 16], f.clone(), c, 0.06, None);
            let gx = if right { rect.right() - g.size().x } else { rect.left() };
            pc.galley(Pos2::new(gx, rect.top() + y), g, c);
        }
    }
}

fn minis(p: &Painter, stage: &Stage, o: f32) {
    if o <= 0.0 {
        return;
    }
    let inset = (stage.w * 0.21).clamp(326.0, 520.0);
    let f = FontId::monospace(9.5);
    let lh = 9.5 * 1.4;
    for (x, label, bars) in [
        (inset, "SYS.KERNEL // 0x004A1F", [0.86, 0.62, 0.94, 0.48]),
        (stage.w - inset - 210.0, "BUS.ALLOC // 48.0KHZ", [0.78, 0.92, 0.55, 0.80]),
    ] {
        let c = rgba(210, 232, 252, 0.38 * o);
        let g = draw::galley(p, label, f.clone(), c, 0.0, None);
        p.galley(stage.at(x, 172.0), g, c);
        for (k, bw) in bars.iter().enumerate() {
            let r = Rect::from_min_size(stage.at(x, 172.0 + lh + 4.0 + k as f32 * 6.0), Vec2::new(210.0 * bw, 2.0));
            draw::gradient(p, r, false, &[(0.0, rgba(215, 236, 255, 0.45 * o)), (1.0, Color32::TRANSPARENT)]);
        }
    }
}

/// The telemetry canvas bottom-left (`drawScopes`): three waveforms, readouts and the pulse
/// amplitude spectrum. `t` is seconds since start.
fn scopes(p: &Painter, stage: &Stage, t: f32, n_titles: usize, o: f32) {
    if o <= 0.0 {
        return;
    }
    let left = (stage.w * 0.048).clamp(68.0, 140.0);
    let o0 = stage.at(left, stage.h - 78.0 - 205.0);
    let pt = |x: f32, y: f32| o0 + Vec2::new(x, y);
    let c = |r: u8, g: u8, b: u8, a: f32| rgba(r, g, b, a * o);
    let boxed = |x: f32, y: f32, bw: f32, bh: f32| {
        let r = Rect::from_min_size(pt(x, y), Vec2::new(bw, bh));
        p.rect_filled(r, 0.0, c(8, 18, 32, 0.42));
        p.rect_stroke(r, 0.0, Stroke::new(1.0, c(210, 232, 252, 0.34)), eframe::egui::StrokeKind::Inside);
    };
    let (bx, by, bw, bh) = (2.0, 2.0, 250.0, 96.0);
    boxed(bx, by, bw, bh);
    boxed(bx + bw + 4.0, by, 70.0, bh);
    for ch in 0..3 {
        let chf = ch as f32;
        let cy = by + 18.0 + chf * 30.0;
        p.line_segment([pt(bx + 6.0, cy), pt(bx + bw - 6.0, cy)], Stroke::new(1.0, c(210, 232, 252, 0.16)));
        let span = bw - 12.0;
        let pts: Vec<Pos2> = (0..=(span / 3.0) as usize)
            .map(|k| {
                let x = k as f32 * 3.0;
                let phase = x * 0.085 - t * (5.2 + chf * 1.4);
                let d = x / span - (t * 0.65 + chf * 0.31) % 1.0;
                let spike = phase.sin() * (-d * d * 42.0).exp();
                pt(bx + 6.0 + x, cy + spike * 11.0 + (x * 0.25 + t * 9.0 + chf).sin() * 1.3)
            })
            .collect();
        let col = if ch == 1 { c(165, 220, 255, 0.82) } else { c(232, 244, 255, 0.78) };
        p.add(Shape::line(pts, Stroke::new(1.0, col)));
    }
    let rx = o0.x + bx + bw + 10.0;
    fill_text(p, rx, o0.y + by + 22.0, &format!("{:.1} HZ", 59.4 + (t * 7.0).sin() * 0.6), font(Face::Orb700, 10.0), c(230, 242, 255, 0.82));
    fill_text(p, rx, o0.y + by + 48.0, "SYNC", FontId::monospace(9.0), c(180, 212, 242, 0.65));
    fill_text(p, rx, o0.y + by + 60.0, "48.0K", FontId::monospace(9.0), c(180, 212, 242, 0.65));
    fill_text(p, rx, o0.y + by + 86.0, &format!("{n_titles:02} AC"), font(Face::Orb700, 12.0), c(235, 246, 255, 0.9));

    let (sy, sw, sh) = (108.0, 330.0 - 4.0, 94.0);
    boxed(bx, sy, sw, sh);
    fill_text(p, o0.x + bx + 8.0, o0.y + sy + 14.0, "PULSE AMPLITUDE", font(Face::Orb700, 9.0), c(210, 232, 252, 0.62));
    let bars = 46;
    let bar_w = (sw - 16.0) / bars as f32;
    for i in 0..bars {
        let fi = i as f32;
        let nrm = ((fi * 0.42 + t * 5.6).sin() * (fi * 0.19 - t * 3.1).cos()).abs();
        let bh = 4.0 + nrm * 34.0;
        let col = if i % 9 == 0 { c(255, 140, 120, 0.62) } else { c(218, 236, 255, 0.52) };
        p.rect_filled(Rect::from_min_size(pt(bx + 8.0 + fi * bar_w, sy + 56.0 - bh), Vec2::new((bar_w - 2.0).max(1.5), bh)), 0.0, col);
    }
    for wv in 0..2 {
        let wf = wv as f32;
        let base = sy + 72.0 + wf * 11.0;
        let pts: Vec<Pos2> = (0..=((sw - 16.0) / 4.0) as usize)
            .map(|k| {
                let x = k as f32 * 4.0;
                pt(bx + 8.0 + x, base + (x * 0.11 + t * (6.0 + wf * 3.0)).sin() * (2.6 + wf))
            })
            .collect();
        let col = if wv == 0 { c(220, 238, 255, 0.65) } else { c(135, 205, 255, 0.45) };
        p.add(Shape::line(pts, Stroke::new(1.0, col)));
    }
}

fn tags(p: &Painter, stage: &Stage, o: f32) {
    if o <= 0.0 {
        return;
    }
    let span = (stage.w - 760.0).min(740.0);
    let left = (stage.w - span) / 2.0;
    let bottom = stage.h - (stage.h * 0.23).clamp(190.0, 250.0);
    let (th, dx) = (17.5, -10.0 * (1.0 - o));
    let labels = ["NS-010000", "RECOMP-BUS", "EN-SYNC"];
    let widths: Vec<f32> = labels.iter().map(|l| 14.0 + 12.0 + css_width(p, l, Face::Orb700, 10.0, 0.18)).collect();
    let gap = (span - widths.iter().sum::<f32>()) / 2.0;
    let mut x = left + dx;
    for (label, tw) in labels.iter().zip(&widths) {
        let r = Rect::from_min_size(stage.at(x, bottom - th), Vec2::new(*tw, th));
        p.rect_filled(r, 0.0, rgba(10, 20, 34, 0.35 * o));
        p.line_segment([r.left_bottom(), r.right_bottom()], Stroke::new(1.0, rgba(190, 224, 255, 0.32 * o)));
        p.rect_filled(Rect::from_center_size(Pos2::new(r.left() + 7.0 + 3.0, r.center().y), Vec2::splat(4.0)), 0.0, rgba(223, 242, 255, o));
        css_text(p, Pos2::new(r.left() + 7.0 + 12.0, r.center().y), Align2::LEFT_CENTER, label, Face::Orb700, 10.0, rgba(215, 234, 252, 0.62 * o), 0.18, None);
        x += tw + gap;
    }
}

/// MAIN SYSTEM, the rule, the scrambled NEST PROGRAM ACTIVE line and the check rows.
fn center(p: &Painter, stage: &Stage, t: f32, tr: &dyn Fn(f32, f32, fn(f32) -> f32) -> f32, n_titles: usize) {
    let cx = stage.w / 2.0;
    let (main_h, sub_h) = (30.0 * 1.26, 18.0 * 1.26);
    let total = main_h + 10.0 + 1.0 + 11.0 + sub_h + 26.0 + 4.0 * 21.0 + 3.0 * 11.0;
    let top = stage.h * 0.45 - total / 2.0;

    let mo = tr(120.0, 280.0, ease_out);
    if mo > 0.0 {
        let size = 30.0 * (1.06 - 0.06 * tr(120.0, 320.0, snap));
        // padding-left equal to the letter spacing balances the trailing spacing, so the glyphs sit centered.
        let c = stage.at(cx + 0.34 * size / 2.0, top + main_h / 2.0);
        css_text(p, c, Align2::CENTER_CENTER, "MAIN SYSTEM", Face::Orb700, size, rgba(243, 248, 255, mo), 0.34, Some((rgba(170, 220, 255, 0.45 * mo), 22.0)));
    }

    let ly = top + main_h + 10.0;
    let lw = 460.0 * tr(120.0, 380.0, |x| bezier(0.16, 0.84, 0.24, 1.0, x));
    if lw > 0.5 {
        let r = Rect::from_center_size(stage.at(cx, ly + 0.5), Vec2::new(lw, 1.0));
        draw::glow(p, r, rgba(160, 215, 255, 0.45), 12.0, 0.0);
        let (edge, mid) = (rgba(235, 245, 255, 0.45), rgba(245, 250, 255, 0.95));
        draw::gradient(p, r, false, &[(0.0, edge), (0.2, mid), (0.8, mid), (1.0, edge)]);
        for x in [r.left() - 4.0, r.right()] {
            let sq = Rect::from_min_size(Pos2::new(x, r.top() - 1.5), Vec2::splat(4.0));
            draw::glow(p, sq, Color32::WHITE, 8.0, 0.0);
            p.rect_filled(sq, 0.0, Color32::WHITE);
        }
    }

    sub_line(p, stage.at(cx, ly + 1.0 + 11.0 + sub_h / 2.0), t, tr);

    let ct = ly + 1.0 + 11.0 + sub_h + 26.0;
    let vals = [format!("{n_titles} OK"), "NORM".into(), "SYNC".into(), "ON".into()];
    for (i, (label, val)) in CHECKS.iter().zip(vals).enumerate() {
        let on_at = CHECK_AT[i];
        let o = tr(on_at, 180.0, ease_out);
        if o <= 0.0 {
            continue;
        }
        let ok = tr(on_at + 115.0, 250.0, ease_out);
        let dx = -14.0 * (1.0 - tr(on_at, 220.0, snap));
        let r = Rect::from_min_size(stage.at(cx - 163.0 + dx, ct + i as f32 * 32.0), Vec2::new(326.0, 21.0));
        let (a0, a1, mid) = (0.2 - 0.04 * ok, 0.07 - 0.03 * ok, 0.75 + 0.1 * ok);
        draw::gradient(p, r, false, &[(0.0, rgba(195, 220, 245, a0 * o)), (mid, rgba(195, 220, 245, a1 * o)), (1.0, Color32::TRANSPARENT)]);
        p.rect_filled(Rect::from_min_size(r.min, Vec2::new(2.0, 21.0)), 0.0, rgba(235, 246, 255, 0.8 * o));
        let cy = r.center().y;
        let sq = Rect::from_min_size(Pos2::new(r.left() + 12.0, cy - 2.5), Vec2::splat(5.0));
        draw::glow(p, sq, rgba(255, 255, 255, o), 6.0, 0.0);
        p.rect_filled(sq, 0.0, rgba(255, 255, 255, o));
        let lbl = css_text(p, Pos2::new(sq.right() + 8.0, cy), Align2::LEFT_CENTER, label, Face::Orb700, 11.0, rgba(235, 245, 255, 0.92 * o), 0.16, None);
        let shown = if t >= on_at + 115.0 { val.as_str() } else { "..." };
        let vw = css_width(p, shown, Face::Orb700, 11.0, 0.16).max(52.0);
        let vx = r.right() - 10.0;
        css_text(p, Pos2::new(vx, cy), Align2::RIGHT_CENTER, shown, Face::Orb700, 11.0, rgba(255, 255, 255, o), 0.16, Some((rgba(150, 215, 255, 0.55 * o), 8.0)));
        let sl = css_text(p, Pos2::new(vx - vw - 10.0, cy), Align2::RIGHT_CENTER, "///", Face::Orb700, 10.0, rgba(210, 230, 250, 0.55 * o), 0.08, None);
        let (mut x, x1) = (lbl.right() + 8.0, sl.left() - 8.0);
        while x < x1 {
            p.rect_filled(Rect::from_min_max(Pos2::new(x, cy), Pos2::new((x + 2.0).min(x1), cy + 1.0)), 0.0, rgba(220, 238, 255, 0.45 * o));
            x += 5.0;
        }
    }
}

/// `.b-sub`: hidden INITIALIZING, then a blurred, stretched scramble that locks into
/// NEST PROGRAM ACTIVE while its letter spacing tightens.
fn sub_line(p: &Painter, c: Pos2, t: f32, tr: &dyn Fn(f32, f32, fn(f32) -> f32) -> f32) {
    let (smear_o, smear_x, lock) = (tr(380.0, 260.0, ease_out), tr(380.0, 340.0, snap), tr(740.0, 340.0, ease_out));
    let o = 0.78 * smear_o + 0.22 * tr(740.0, 260.0, ease_out);
    if o <= 0.0 {
        return;
    }
    let blur = 6.0 - 3.5 * tr(380.0, 340.0, ease_out) - 2.5 * lock;
    let spacing = 0.58 - 0.24 * tr(740.0, 360.0, snap);
    let scale_x = 1.22 - 0.12 * smear_x - 0.1 * tr(740.0, 340.0, snap);

    const FINAL: &str = "NEST PROGRAM ACTIVE";
    const GLYPHS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789/-_";
    let pr = ((t - 380.0) / 380.0).clamp(0.0, 1.0);
    let locked = (pr * FINAL.len() as f32).floor() as usize;
    let tick = (t / 28.0).floor() as usize;
    let text: String = FINAL
        .bytes()
        .enumerate()
        .map(|(i, ch)| if ch == b' ' || i < locked || pr >= 1.0 { ch as char } else { GLYPHS[(tick + i * 7) % GLYPHS.len()] as char })
        .collect();

    // scaleX has no text equivalent here, so the extra width goes into the letter spacing.
    let base_w = css_width(p, &text, Face::Orb700, 18.0, spacing);
    let c = c + Vec2::new(spacing * 18.0 / 2.0, 0.0);
    let spacing = spacing + base_w * (scale_x - 1.0) / (FINAL.len() as f32 * 18.0);
    let glow = rgba(150, 210, 255, 0.35 * o);
    if blur > 0.3 {
        let soft = rgba(226, 240, 255, 0.92 * o * 0.3);
        for dx in [-blur, -blur / 2.0, blur / 2.0, blur] {
            css_text(p, c + Vec2::new(dx, 0.0), Align2::CENTER_CENTER, &text, Face::Orb700, 18.0, soft, spacing, None);
        }
    }
    css_text(p, c, Align2::CENTER_CENTER, &text, Face::Orb700, 18.0, rgba(226, 240, 255, 0.92 * o * (1.0 - blur / 9.0)), spacing, Some((glow, 14.0)));
}

fn gauge(p: &Painter, stage: &Stage, t: f32, o: f32) {
    if o <= 0.0 {
        return;
    }
    let gw = (stage.w * 0.44).clamp(680.0, 920.0);
    let total = 7.0 + 8.0 + 8.0 + 4.0 + 11.0 * 1.26 + 4.0;
    let top = stage.h - 84.0 - total;
    let left = (stage.w - gw) / 2.0;
    let bar = Rect::from_min_size(stage.at(left, top), Vec2::new(gw, 7.0));
    p.rect_filled(bar, 0.0, rgba(4, 10, 20, 0.55 * o));
    p.rect_stroke(bar, 0.0, Stroke::new(1.0, rgba(220, 238, 255, 0.35 * o)), eframe::egui::StrokeKind::Inside);
    for x in [bar.left() - 6.0, bar.right() + 5.0] {
        p.rect_filled(Rect::from_min_max(Pos2::new(x, bar.top() - 5.0), Pos2::new(x + 1.0, bar.bottom() + 5.0)), 0.0, rgba(235, 246, 255, 0.8 * o));
    }
    let pr = ((t - 0.22) / 1.65).clamp(0.0, 1.0);
    let eased = 1.0 - (1.0 - pr).powf(2.2);
    if eased > 0.0 {
        let inner = bar.shrink(1.0);
        let fill = Rect::from_min_size(inner.min, Vec2::new(inner.width() * eased, inner.height()));
        draw::glow(p, fill, rgba(170, 220, 255, 0.65 * o), 12.0, 0.0);
        draw::gradient(p, fill, false, &[(0.0, rgba(175, 216, 255, 0.8 * o)), (1.0, rgba(234, 245, 255, o))]);
    }
    let ty = bar.bottom() + 8.0;
    let mut x = 0.0;
    while x < gw {
        let f = x / gw;
        let mask = if f < 0.18 { f / 0.18 } else if f > 0.82 { (1.0 - f) / 0.18 } else { 1.0 };
        p.rect_filled(Rect::from_min_size(Pos2::new(bar.left() + x, ty), Vec2::new(1.0, 8.0)), 0.0, rgba(215, 234, 252, 0.32 * mask * o));
        x += 16.0;
    }
    let pct = format!("{:03}", (eased * 100.0).round() as u32);
    let tw = css_width(p, &pct, Face::Orb700, 11.0, 0.14);
    let box_r = Rect::from_center_size(Pos2::new(bar.center().x, ty + 8.0 + 4.0 + (11.0 * 1.26 + 4.0) / 2.0), Vec2::new(tw + 18.0, 11.0 * 1.26 + 4.0));
    p.rect_filled(box_r, 0.0, rgba(4, 10, 20, 0.72 * o));
    p.rect_stroke(box_r, 0.0, Stroke::new(1.0, rgba(225, 240, 255, 0.65 * o)), eframe::egui::StrokeKind::Inside);
    css_text(p, box_r.center(), Align2::CENTER_CENTER, &pct, Face::Orb700, 11.0, rgba(238, 246, 255, o), 0.14, None);
}

#[cfg(test)]
mod tests {
    use super::bezier;

    #[test]
    fn bezier_matches_endpoints_and_linear() {
        assert!(bezier(0.2, 0.8, 0.2, 1.0, 0.0).abs() < 1e-3);
        assert!((bezier(0.2, 0.8, 0.2, 1.0, 1.0) - 1.0).abs() < 1e-3);
        assert!((bezier(0.25, 0.25, 0.75, 0.75, 0.4) - 0.4).abs() < 1e-3);
        assert!(bezier(0.0, 0.0, 0.58, 1.0, 0.5) > 0.5);
    }
}
