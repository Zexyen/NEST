//! Painting helpers that stand in for the old UI's CSS: gradients, letter-spaced text,
//! glows, slanted panels and the controller button glyphs.

use super::theme::{alpha, font, hex, Face};
use eframe::egui::{
    self, epaint::Mesh, text::LayoutJob, Align, Align2, Color32, CornerRadius, FontId, Galley, Painter, Pos2, Rect,
    Shape, Stroke, StrokeKind, TextFormat, Vec2,
};
use std::sync::Arc;

/// Lay out text with CSS-style letter spacing (`spacing_em` × font size, like `.16em`).
/// `wrap` is a max width for wrapping, or `None` for a single line.
pub fn galley(p: &Painter, text: &str, font_id: FontId, color: Color32, spacing_em: f32, wrap: Option<f32>) -> Arc<Galley> {
    let mut job = LayoutJob::default();
    // The bundled fonts lack ✓ ✕ ●; swap in the closest glyphs they do have.
    let text: String = text.chars().map(|c| match c {
        '✓' => '✔',
        '✕' => '✖',
        '●' => '•',
        c => c,
    }).collect();
    job.append(
        &text,
        0.0,
        TextFormat { extra_letter_spacing: spacing_em * font_id.size, font_id, color, ..Default::default() },
    );
    if let Some(w) = wrap {
        job.wrap.max_width = w;
    }
    job.halign = Align::LEFT;
    p.layout_job(job)
}

/// Draw text anchored at `pos` by `anchor`; returns the painted rect.
/// Trailing letter-spacing is excluded from the anchor math so centered text stays centered.
pub fn text(p: &Painter, pos: Pos2, anchor: Align2, s: &str, face: Face, size: f32, color: Color32, spacing_em: f32) -> Rect {
    let g = galley(p, s, font(face, size), color, spacing_em, None);
    let trail = if s.is_empty() { 0.0 } else { spacing_em * size };
    let size_v = Vec2::new((g.size().x - trail).max(0.0), g.size().y);
    let rect = anchor.anchor_size(pos, size_v);
    p.galley(rect.min, g, color);
    rect
}

/// Wrapped paragraph text starting at `top_left`; returns the painted rect.
pub fn paragraph(p: &Painter, top_left: Pos2, width: f32, s: &str, face: Face, size: f32, color: Color32, spacing_em: f32) -> Rect {
    let g = galley(p, s, font(face, size), color, spacing_em, Some(width));
    let rect = Rect::from_min_size(top_left, g.size());
    p.galley(top_left, g, color);
    rect
}

/// Width a single line of text would take (without trailing letter-spacing).
pub fn text_width(p: &Painter, s: &str, face: Face, size: f32, spacing_em: f32) -> f32 {
    let g = galley(p, s, font(face, size), Color32::WHITE, spacing_em, None);
    (g.size().x - if s.is_empty() { 0.0 } else { spacing_em * size }).max(0.0)
}

/// Linear gradient through color stops (`t` in 0..1). `vertical` runs top→bottom, else left→right.
pub fn gradient(p: &Painter, rect: Rect, vertical: bool, stops: &[(f32, Color32)]) {
    if stops.is_empty() {
        return;
    }
    let mut mesh = Mesh::default();
    let mut push = |t: f32, c: Color32| {
        let (a, b) = if vertical {
            let y = egui::lerp(rect.top()..=rect.bottom(), t);
            (Pos2::new(rect.left(), y), Pos2::new(rect.right(), y))
        } else {
            let x = egui::lerp(rect.left()..=rect.right(), t);
            (Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom()))
        };
        mesh.colored_vertex(a, c);
        mesh.colored_vertex(b, c);
    };
    let mut pts: Vec<(f32, Color32)> = stops.to_vec();
    if pts[0].0 > 0.0 {
        pts.insert(0, (0.0, pts[0].1));
    }
    if pts.last().unwrap().0 < 1.0 {
        let last = pts.last().unwrap().1;
        pts.push((1.0, last));
    }
    for (t, c) in &pts {
        push(*t, *c);
    }
    for i in 0..(pts.len() as u32 - 1) {
        let k = i * 2;
        mesh.add_triangle(k, k + 1, k + 2);
        mesh.add_triangle(k + 1, k + 3, k + 2);
    }
    p.add(Shape::mesh(mesh));
}

/// Soft glow around a rect (approximates CSS `box-shadow: 0 0 <blur> <color>`).
pub fn glow(p: &Painter, rect: Rect, color: Color32, blur: f32, radius: f32) {
    let steps = 6;
    for i in (1..=steps).rev() {
        let t = i as f32 / steps as f32;
        let a = (1.0 - t) * (1.0 - t) * 0.35;
        p.rect_filled(rect.expand(blur * t), CornerRadius::same((radius + blur * t) as u8), alpha(color, a * color.a() as f32 / 255.0));
    }
}

pub fn fill(p: &Painter, rect: Rect, radius: f32, color: Color32) {
    p.rect_filled(rect, CornerRadius::same(radius as u8), color);
}

pub fn stroke(p: &Painter, rect: Rect, radius: f32, width: f32, color: Color32) {
    p.rect_stroke(rect, CornerRadius::same(radius as u8), Stroke::new(width, color), StrokeKind::Inside);
}

/// Polygon with the corners cut like CSS `clip-path: polygon(...)`: `cut` px off the
/// top-left and bottom-right corners (the AC-style slanted panels and buttons).
pub fn slanted(rect: Rect, cut: f32) -> Vec<Pos2> {
    vec![
        Pos2::new(rect.left() + cut, rect.top()),
        rect.right_top(),
        Pos2::new(rect.right(), rect.bottom() - cut),
        Pos2::new(rect.right() - cut, rect.bottom()),
        rect.left_bottom(),
        Pos2::new(rect.left(), rect.top() + cut),
    ]
}

/// Parallelogram (toast shape): top edge shifted right by `skew`.
pub fn parallelogram(rect: Rect, skew: f32) -> Vec<Pos2> {
    vec![
        Pos2::new(rect.left() + skew, rect.top()),
        rect.right_top(),
        Pos2::new(rect.right() - skew, rect.bottom()),
        rect.left_bottom(),
    ]
}

pub fn poly(p: &Painter, pts: Vec<Pos2>, fill: Color32, stroke: Stroke) {
    p.add(Shape::convex_polygon(pts, fill, stroke));
}

/// Controller prompt style, from the `button_prompts` setting or the last pad used.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PromptMode {
    Xbox,
    PlayStation,
    Switch,
    Keyboard,
}

/// Logical buttons the hint bar shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Btn {
    A,
    B,
    X,
    Y,
    Lb,
    Rb,
    Del,
    Menu,
}

enum GlyphFace {
    Round(Color32, Label),
    Pill(Label),
    Key(Label),
}

#[derive(Clone, Copy)]
enum Label {
    Text(&'static str),
    Cross,
    Circle,
    Square,
    Triangle,
    LBracket,
    RBracket,
    MenuLines,
}

const GA: Color32 = hex(0x5cff9d);
const GB: Color32 = hex(0xff5a6a);
const GX: Color32 = hex(0x5fa8ff);
const GY: Color32 = hex(0xffd23a);

fn glyph_face(b: Btn, m: PromptMode) -> GlyphFace {
    use GlyphFace::*;
    use Label::*;
    match m {
        PromptMode::Keyboard => Key(match b {
            Btn::A => Text("ENTER"),
            Btn::B => Text("ESC"),
            Btn::X => Text("X"),
            Btn::Y => Text("Y"),
            Btn::Lb => LBracket,
            Btn::Rb => RBracket,
            Btn::Del => Text("DEL"),
            Btn::Menu => Text("TAB"),
        }),
        PromptMode::PlayStation => match b {
            Btn::A => Round(GX, Cross),
            Btn::B => Round(GB, Circle),
            Btn::X => Round(GX, Square),
            Btn::Y | Btn::Del => Round(GA, Triangle),
            Btn::Lb => Pill(Text("L1")),
            Btn::Rb => Pill(Text("R1")),
            Btn::Menu => Pill(Text("OPTIONS")),
        },
        PromptMode::Switch => match b {
            Btn::A => Round(GA, Text("B")),
            Btn::B => Round(GB, Text("A")),
            Btn::X => Round(GX, Text("Y")),
            Btn::Y | Btn::Del => Round(GY, Text("X")),
            Btn::Lb => Pill(Text("L")),
            Btn::Rb => Pill(Text("R")),
            Btn::Menu => Pill(Text("+")),
        },
        PromptMode::Xbox => match b {
            Btn::A => Round(GA, Text("A")),
            Btn::B => Round(GB, Text("B")),
            Btn::X => Round(GX, Text("X")),
            Btn::Y | Btn::Del => Round(GY, Text("Y")),
            Btn::Lb => Pill(Text("LB")),
            Btn::Rb => Pill(Text("RB")),
            Btn::Menu => Pill(MenuLines),
        },
    }
}

fn label_width(p: &Painter, l: Label) -> f32 {
    match l {
        Label::Text(s) => text_width(p, s, Face::Orb900, 11.0, 0.1),
        _ => 12.0,
    }
}

fn draw_label(p: &Painter, c: Pos2, l: Label, color: Color32) {
    let s = Stroke::new(2.2, color);
    // Shapes are drawn in a 12x12 box centered on `c`, matching the old SVG glyphs.
    let at = |x: f32, y: f32| Pos2::new(c.x - 6.0 + x, c.y - 6.0 + y);
    match l {
        Label::Text(t) => {
            text(p, c, Align2::CENTER_CENTER, t, Face::Orb900, 11.0, color, 0.1);
        }
        Label::Cross => {
            p.line_segment([at(2.5, 2.5), at(9.5, 9.5)], s);
            p.line_segment([at(9.5, 2.5), at(2.5, 9.5)], s);
        }
        Label::Circle => {
            p.circle_stroke(c, 4.0, s);
        }
        Label::Square => {
            p.rect_stroke(Rect::from_min_size(at(2.2, 2.2), Vec2::splat(7.6)), 0.0, s, StrokeKind::Middle);
        }
        Label::Triangle => {
            p.add(Shape::closed_line(vec![at(6.0, 1.8), at(10.4, 9.7), at(1.6, 9.7)], s));
        }
        Label::LBracket => {
            p.add(Shape::line(vec![at(7.5, 1.5), at(4.5, 1.5), at(4.5, 10.5), at(7.5, 10.5)], s));
        }
        Label::RBracket => {
            p.add(Shape::line(vec![at(4.5, 1.5), at(7.5, 1.5), at(7.5, 10.5), at(4.5, 10.5)], s));
        }
        Label::MenuLines => {
            for y in [3.5, 6.0, 8.5] {
                p.line_segment([at(2.5, y), at(9.5, y)], s);
            }
        }
    }
}

/// Draw a button prompt with its left edge at `left` and vertical center `cy`.
/// Returns its width (without the 8px gap the old UI put after it).
pub fn prompt_glyph(p: &Painter, left: f32, cy: f32, b: Btn, m: PromptMode) -> f32 {
    match glyph_face(b, m) {
        GlyphFace::Round(bg, l) => {
            let c = Pos2::new(left + 12.0, cy);
            p.circle_filled(c, 12.0, bg);
            draw_label(p, c, l, hex(0x02050c));
            24.0
        }
        GlyphFace::Pill(l) | GlyphFace::Key(l) => {
            let key = matches!(glyph_face(b, m), GlyphFace::Key(_));
            let w = (label_width(p, l) + 14.0).max(26.0);
            let r = Rect::from_min_size(Pos2::new(left, cy - 12.0), Vec2::new(w, 24.0));
            if key {
                fill(p, r, 4.0, hex(0x102238));
                stroke(p, r, 4.0, 1.0, hex(0x3c5f8a));
                draw_label(p, r.center(), l, hex(0xeaf3ff));
            } else {
                fill(p, r, 4.0, hex(0xc4d2e4));
                draw_label(p, r.center(), l, hex(0x02050c));
            }
            w
        }
    }
}

/// Width `prompt_glyph` would draw, for layout.
pub fn prompt_width(p: &Painter, b: Btn, m: PromptMode) -> f32 {
    match glyph_face(b, m) {
        GlyphFace::Round(..) => 24.0,
        GlyphFace::Pill(l) | GlyphFace::Key(l) => (label_width(p, l) + 14.0).max(26.0),
    }
}

/// Paint an image texture covering `rect` like CSS `object-fit: cover` with
/// `object-position: <fx> <fy>` (0..1 each, 0.5 = center).
pub fn image_cover(p: &Painter, tex: &egui::TextureHandle, rect: Rect, fx: f32, fy: f32, tint: Color32) {
    let [iw, ih] = tex.resolution().map(|v| v as f32);
    if iw <= 0.0 || ih <= 0.0 {
        return;
    }
    let scale = (rect.width() / iw).max(rect.height() / ih);
    let (vw, vh) = (rect.width() / (iw * scale), rect.height() / (ih * scale));
    let u0 = (1.0 - vw) * fx;
    let v0 = (1.0 - vh) * fy;
    let uv = Rect::from_min_max(Pos2::new(u0, v0), Pos2::new(u0 + vw, v0 + vh));
    p.image(tex.id(), rect, uv, tint);
}

/// Paint an image scaled to fit inside `rect` (CSS `object-fit: contain`), centered.
pub fn image_contain(p: &Painter, tex: &egui::TextureHandle, rect: Rect, tint: Color32) -> Rect {
    let [iw, ih] = tex.resolution().map(|v| v as f32);
    let scale = (rect.width() / iw).min(rect.height() / ih);
    let r = Rect::from_center_size(rect.center(), Vec2::new(iw * scale, ih * scale));
    p.image(tex.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), tint);
    r
}

/// Parse a CSS `object-position` such as "center 30%" into (fx, fy).
pub fn parse_focus(s: &str) -> (f32, f32) {
    let parse = |t: &str| match t {
        "left" | "top" => Some(0.0),
        "center" => Some(0.5),
        "right" | "bottom" => Some(1.0),
        _ => t.strip_suffix('%').and_then(|v| v.parse::<f32>().ok()).map(|v| v / 100.0),
    };
    let mut it = s.split_whitespace();
    let fx = it.next().and_then(parse).unwrap_or(0.5);
    let fy = it.next().and_then(parse).unwrap_or(0.5);
    (fx, fy)
}
