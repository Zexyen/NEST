//! Screen chrome shared by every screen: the top bar, the hint bar and the toast.

use super::draw::{self, Btn};
use super::screens::common;
use super::theme::{self, alpha, hex, rgba, Face};
use super::{NestApp, Screen, Stage};
use crate::assets;
use crate::gui::audio::Sfx;
use eframe::egui::{self, Align2, Color32, Pos2, Rect, Stroke, StrokeKind, Ui, Vec2};
use serde_json::json;
use std::time::{Duration, Instant};

/// Top bar items, in the order the controller's top-menu focus walks them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TopItem {
    Brand,
    Coll,
    Mods,
    Settings,
    Update,
    Restart,
    Discs,
    Mute,
    Gear,
}

enum Pill {
    Update(String),
    Restart,
    Progress(String),
}

fn update_pill(app: &NestApp) -> Option<Pill> {
    let u = &app.s["nest_update"];
    if u["available"] == true {
        let lbl = if u["status"] == "error" { "RETRY UPDATE" } else { "UPDATE" };
        return Some(Pill::Update(format!("{lbl} v{}", u["latest_version"].as_str().unwrap_or(""))));
    }
    if u["status"] == "ready" {
        return Some(Pill::Restart);
    }
    if u["busy"] == true && u["status"] != "checking" {
        let (d, t) = (u["downloaded"].as_f64().unwrap_or(0.0), u["total"].as_f64().unwrap_or(0.0));
        let pct = if t > 0.0 { (d * 100.0 / t).floor() } else { 0.0 };
        return Some(Pill::Progress(format!("UPDATING {pct}%")));
    }
    None
}

pub fn top_items(app: &NestApp) -> Vec<TopItem> {
    let mut v = vec![TopItem::Brand, TopItem::Coll, TopItem::Mods, TopItem::Settings];
    match update_pill(app) {
        Some(Pill::Update(_)) => v.push(TopItem::Update),
        Some(Pill::Restart) => v.push(TopItem::Restart),
        _ => {}
    }
    v.extend([TopItem::Discs, TopItem::Mute, TopItem::Gear]);
    v
}

/// The top-bar tab that is lit for the current screen.
fn active_item(app: &NestApp) -> TopItem {
    match app.screen {
        Screen::Mods => TopItem::Mods,
        Screen::Settings => TopItem::Settings,
        _ => TopItem::Coll,
    }
}

pub fn open_top_menu(app: &mut NestApp) {
    let items = top_items(app);
    if items.is_empty() {
        return;
    }
    let on = active_item(app);
    app.st.coll.action_focus = None;
    app.top_focus = Some(items.iter().position(|&i| i == on).unwrap_or(0));
    app.sfx(Sfx::Tab);
}

/// What clicking (or selecting with the pad) a top bar item does.
pub fn activate(app: &mut NestApp, item: TopItem) {
    match item {
        TopItem::Brand => app.go(Screen::Title),
        TopItem::Coll => app.go(Screen::Coll),
        TopItem::Mods => app.go(Screen::Mods),
        TopItem::Settings | TopItem::Gear => app.go(Screen::Settings),
        TopItem::Update => {
            app.sfx(Sfx::Confirm);
            app.toast_for("Downloading NEST update...", false, 3000);
            app.api_bg("nest/update/install", json!({}), |_, _| {});
        }
        TopItem::Restart => {
            app.sfx(Sfx::Confirm);
            app.restart_for_update();
        }
        TopItem::Discs => {
            app.disc_modal = true;
            app.sfx(Sfx::Confirm);
        }
        TopItem::Mute => app.toggle_mute(),
    }
}

/// Controller focus ring (`.padfocus`): 2px accent outline 3px out, with a glow.
pub fn pad_focus(p: &egui::Painter, rect: Rect, acc: Color32) {
    let r = rect.expand(4.0);
    draw::glow(p, r, alpha(acc, 0.5), 14.0, 0.0);
    p.rect_stroke(r, 0.0, Stroke::new(2.0, acc), StrokeKind::Middle);
}

/// Draw the top bar for the current screen; `acc` is the screen's accent (`--acc`).
pub fn topbar(app: &mut NestApp, ui: &mut Ui, stage: &Stage, acc: Color32) {
    let p = ui.painter().clone();
    let bar = stage.r(0.0, 0.0, stage.w, 78.0);
    draw::gradient(&p, bar, true, &[(0.0, rgba(3, 6, 14, 0.92)), (0.72, rgba(3, 6, 14, 0.55)), (1.0, Color32::TRANSPARENT)]);
    let cy = bar.center().y;
    let focus = app.top_focus.and_then(|i| top_items(app).get(i).copied());
    let active = active_item(app);
    let mut clicked = None;

    // Brand: icon mark + wordmark.
    let mut x = stage.rect.min.x + stage.pad_x;
    let word_w = draw::text_width(&p, "NEST PROGRAM", Face::Orb900, 17.0, 0.2);
    let brand = Rect::from_min_size(Pos2::new(x, cy - 23.0), Vec2::new(46.0 + 14.0 + word_w, 46.0));
    let r = common::hit(ui, brand, "top-brand");
    if let Some(tex) = app.tex.get_static(ui.ctx(), "nest-icon-mark", assets::NEST_ICON_MARK_PNG) {
        let icon_r = Rect::from_center_size(Pos2::new(x + 23.0, cy), Vec2::splat(44.0));
        draw::image_contain(&p, &tex, icon_r, Color32::WHITE);
    }
    let hot = r.hovered() || focus == Some(TopItem::Brand);
    if hot {
        draw::glow(&p, Rect::from_min_size(Pos2::new(x + 60.0, cy - 10.0), Vec2::new(word_w, 20.0)), alpha(acc, 0.35), 14.0, 0.0);
    }
    draw::text(&p, Pos2::new(x + 60.0, cy), Align2::LEFT_CENTER, "NEST PROGRAM", Face::Orb900, 17.0, if hot { Color32::WHITE } else { theme::TXT }, 0.2);
    if focus == Some(TopItem::Brand) {
        pad_focus(&p, brand, acc);
    }
    if r.clicked() {
        clicked = Some(TopItem::Brand);
    }
    x = brand.max.x + 28.0 + 30.0;

    // Nav tabs.
    for (item, label) in [(TopItem::Coll, "COLLECTION"), (TopItem::Mods, "MODS"), (TopItem::Settings, "SETTINGS")] {
        let w = draw::text_width(&p, label, Face::Raj700, 15.0, 0.22) + 32.0;
        let rect = Rect::from_min_size(Pos2::new(x, cy - 17.0), Vec2::new(w, 34.0));
        let r = common::hit(ui, rect, label);
        let on = item == active;
        let col = if on || focus == Some(item) {
            Color32::WHITE
        } else if r.hovered() {
            hex(0xdce8f8)
        } else {
            theme::DIM
        };
        draw::text(&p, Pos2::new(x + 16.0, cy), Align2::LEFT_CENTER, label, Face::Raj700, 15.0, col, 0.22);
        if on {
            let u = Rect::from_min_max(Pos2::new(rect.min.x + 16.0, rect.max.y - 2.0), Pos2::new(rect.max.x - 16.0, rect.max.y));
            draw::glow(&p, u, alpha(acc, 0.6), 12.0, 0.0);
            p.rect_filled(u, 0.0, acc);
        }
        if focus == Some(item) {
            pad_focus(&p, rect, acc);
        }
        if r.clicked() {
            clicked = Some(item);
        }
        x += w + 6.0;
    }

    // Right cluster, laid out from the right edge.
    let mut rx = stage.rect.min.x + stage.w - stage.pad_x;
    let (h, m) = crate::platform::local_hm();
    draw::text(&p, Pos2::new(rx, cy), Align2::RIGHT_CENTER, &format!("{h:02}:{m:02}"), Face::Orb700, 15.0, hex(0xd6e6f8), 0.08);
    rx -= 48.0_f32.max(draw::text_width(&p, "00:00", Face::Orb700, 15.0, 0.08)) + 18.0;

    let muted = app.audio.muted;
    for (item, glyph) in [(TopItem::Gear, "⚙"), (TopItem::Mute, if muted { "✕" } else { "♪" })] {
        let rect = Rect::from_min_size(Pos2::new(rx - 34.0, cy - 17.0), Vec2::splat(34.0));
        let r = common::hit(ui, rect, ("top-icon", glyph));
        let hot = r.hovered() || focus == Some(item);
        let dim = item == TopItem::Mute && muted && !hot;
        let o = if dim { 0.48 } else { 1.0 };
        p.rect_filled(rect, 2.0, rgba(8, 18, 34, 0.45).gamma_multiply(o));
        let border = if hot { acc } else { rgba(255, 255, 255, 0.14) };
        p.rect_stroke(rect, 2.0, Stroke::new(1.0, border.gamma_multiply(o)), StrokeKind::Inside);
        let col = if hot { Color32::WHITE } else if dim { hex(0x7f93b0).gamma_multiply(o) } else { hex(0xc4d2e4) };
        if glyph == "✕" {
            let c = rect.center();
            let s = Stroke::new(1.8, col);
            p.line_segment([c + Vec2::new(-5.0, -5.0), c + Vec2::new(5.0, 5.0)], s);
            p.line_segment([c + Vec2::new(5.0, -5.0), c + Vec2::new(-5.0, 5.0)], s);
        } else {
            p.text(rect.center(), Align2::CENTER_CENTER, glyph, egui::FontId::proportional(16.0), col);
        }
        if focus == Some(item) {
            pad_focus(&p, rect, acc);
        }
        if r.clicked() {
            clicked = Some(item);
        }
        rx -= 34.0 + 18.0;
    }

    let sum = &app.s["summary"];
    let discs = format!("DISCS {}/{}", sum["discs_verified"].as_u64().unwrap_or(0), sum["total_titles"].as_u64().unwrap_or(0));
    let mut pills: Vec<(Option<TopItem>, String, bool)> = vec![(Some(TopItem::Discs), discs, false)];
    match update_pill(app) {
        Some(Pill::Update(s)) => pills.push((Some(TopItem::Update), s, true)),
        Some(Pill::Restart) => pills.push((Some(TopItem::Restart), "RESTART TO UPDATE".into(), true)),
        Some(Pill::Progress(s)) => pills.push((None, s, true)),
        None => {}
    }
    for (item, label, upd) in pills {
        let w = draw::text_width(&p, &label, Face::Raj700, 13.0, 0.16) + 26.0;
        let rect = Rect::from_min_size(Pos2::new(rx - w, cy - 13.0), Vec2::new(w, 26.0));
        let r = match item {
            Some(_) => common::hit(ui, rect, ("top-pill", label.as_str())),
            None => ui.interact(rect, ui.scope_id().with("top-progress"), egui::Sense::hover()),
        };
        let hot = item.is_some() && (r.hovered() || focus == item);
        p.rect_filled(rect, 2.0, if hot { rgba(20, 40, 72, 0.75) } else { rgba(8, 18, 34, 0.55) });
        if upd {
            draw::glow(&p, rect, rgba(80, 160, 255, 0.25), 10.0, 2.0);
        }
        let border = if upd || hot { acc } else { rgba(255, 255, 255, 0.16) };
        p.rect_stroke(rect, 2.0, Stroke::new(1.0, border), StrokeKind::Inside);
        let col = if upd || hot { Color32::WHITE } else { hex(0xdce8f8) };
        draw::text(&p, Pos2::new(rect.min.x + 13.0, cy), Align2::LEFT_CENTER, &label, Face::Raj700, 13.0, col, 0.16);
        if item.is_some() && focus == item {
            pad_focus(&p, rect, acc);
        }
        if r.clicked() {
            clicked = item;
        }
        if upd {
            r.on_hover_text(app.s["nest_update"]["message"].as_str().unwrap_or(""));
        }
        rx -= w + 18.0;
    }

    if let Some(item) = clicked {
        app.top_focus = None;
        activate(app, item);
    }
}

/// One entry in the hint bar.
pub struct Hint {
    pub btns: Vec<Btn>,
    pub label: String,
    /// Pushed to the right end of the bar (`.sp`).
    pub right: bool,
    /// Plain text (`<span>`), not clickable.
    pub passive: bool,
}

impl Hint {
    pub fn new(b: Btn, label: &str) -> Self {
        Hint { btns: vec![b], label: label.to_string(), right: false, passive: false }
    }
    pub fn right(mut self) -> Self {
        self.right = true;
        self
    }
    pub fn passive(mut self) -> Self {
        self.passive = true;
        self
    }
    pub fn with(mut self, b: Btn) -> Self {
        self.btns.push(b);
        self
    }
}

/// Draw the hint bar; returns the index of the clicked hint.
pub fn hints(app: &NestApp, ui: &mut Ui, stage: &Stage, items: &[Hint]) -> Option<usize> {
    let p = ui.painter().clone();
    let bar = stage.r(0.0, stage.h - 56.0, stage.w, 56.0);
    draw::gradient(&p, bar, true, &[(0.0, Color32::TRANSPARENT), (1.0, rgba(0, 0, 0, 0.72))]);
    let mode = app.prompt_mode();
    let cy = bar.center().y;
    let widths: Vec<f32> = items
        .iter()
        .map(|h| {
            let glyphs: f32 = h.btns.iter().map(|&b| draw::prompt_width(&p, b, mode) + 8.0).sum();
            let label = if h.label.is_empty() { 0.0 } else { draw::text_width(&p, &h.label.to_uppercase(), Face::Raj600, 14.0, 0.16) };
            glyphs + label
        })
        .collect();
    let mut x = stage.rect.min.x + stage.pad_x;
    let mut clicked = None;
    for (i, h) in items.iter().enumerate() {
        if h.right {
            let rest: f32 = widths[i..].iter().sum::<f32>() + 24.0 * (items.len() - i - 1) as f32;
            x = x.max(stage.rect.min.x + stage.w - stage.pad_x - rest);
        }
        let rect = Rect::from_min_size(Pos2::new(x, cy - 14.0), Vec2::new(widths[i], 28.0));
        let hot = !h.passive && {
            let r = common::hit(ui, rect, ("hint", i));
            if r.clicked() {
                clicked = Some(i);
            }
            r.hovered()
        };
        let mut gx = x;
        for &b in &h.btns {
            gx += draw::prompt_glyph(&p, gx, cy, b, mode) + 8.0;
        }
        if !h.label.is_empty() {
            draw::text(&p, Pos2::new(gx, cy), Align2::LEFT_CENTER, &h.label.to_uppercase(), Face::Raj600, 14.0, if hot { Color32::WHITE } else { hex(0xb9c8dc) }, 0.16);
        }
        x += widths[i] + 24.0;
    }
    clicked
}

/// The status toast, centered above the hint bar.
pub fn toast(app: &NestApp, ui: &Ui, stage: &Stage) {
    let Some(t) = &app.toast else { return };
    let now = Instant::now();
    let fade = Duration::from_millis(200);
    let k = if now < t.until {
        (now.duration_since(t.shown).as_secs_f32() / fade.as_secs_f32()).min(1.0)
    } else {
        1.0 - (now.duration_since(t.until).as_secs_f32() / fade.as_secs_f32()).min(1.0)
    };
    if k <= 0.0 {
        return;
    }
    let p = ui.painter().clone().with_layer_id(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("nest-toast")));
    let acc = if t.bad { theme::BAD } else { theme::ACC };
    let col = alpha(if t.bad { hex(0xffd0d6) } else { theme::TXT }, k);
    let g = draw::galley(&p, &t.msg, theme::font(Face::Raj600, 16.0), col, 0.08, None);
    let w = (g.size().x + 44.0).min(960.0);
    let h = g.size().y + 20.0;
    let cx = stage.rect.center().x;
    let bottom = stage.rect.min.y + stage.h - 66.0 + 16.0 * (1.0 - k);
    let rect = Rect::from_min_max(Pos2::new(cx - w / 2.0, bottom - h), Pos2::new(cx + w / 2.0, bottom));
    draw::glow(&p, rect.translate(Vec2::new(0.0, 12.0)), alpha(Color32::BLACK, 0.7 * k), 36.0, 0.0);
    draw::glow(&p, rect, alpha(acc, 0.35 * k), 16.0, 0.0);
    let pts = draw::parallelogram(rect, 10.0);
    draw::poly(&p, pts, rgba(5, 13, 28, 0.94).gamma_multiply(k), Stroke::new(1.0, acc.gamma_multiply(k)));
    let clip = p.with_clip_rect(rect.shrink2(Vec2::new(12.0, 0.0)));
    clip.galley(Pos2::new(rect.min.x + 22.0, rect.min.y + 10.0), g, col);
}
