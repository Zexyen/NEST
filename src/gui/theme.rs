//! Colors and fonts from the old UI's CSS (`:root` variables, Orbitron / Rajdhani).

use crate::assets;
use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, FontId};
use std::sync::Arc;

pub const fn hex(rgb: u32) -> Color32 {
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

/// `rgba(r,g,b,a)` with a 0..1 alpha, like CSS.
pub fn rgba(r: u8, g: u8, b: u8, a: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(r, g, b, (a.clamp(0.0, 1.0) * 255.0).round() as u8)
}

/// A color with CSS-style 0..1 alpha applied.
pub fn alpha(c: Color32, a: f32) -> Color32 {
    let [r, g, b, _] = c.to_srgba_unmultiplied();
    rgba(r, g, b, a)
}

/// Parse "#rgb" / "#rrggbb" / "#rrggbbaa" (catalog accents and era colors). Falls back to ACC.
pub fn parse_hex(s: &str) -> Color32 {
    let h = s.trim().trim_start_matches('#');
    let v = |i: usize, n: usize| u8::from_str_radix(&h[i..i + n], 16).ok();
    let c = match h.len() {
        3 => (|| Some(Color32::from_rgb(v(0, 1)? * 17, v(1, 1)? * 17, v(2, 1)? * 17)))(),
        6 => (|| Some(Color32::from_rgb(v(0, 2)?, v(2, 2)?, v(4, 2)?)))(),
        8 => (|| Some(Color32::from_rgba_unmultiplied(v(0, 2)?, v(2, 2)?, v(4, 2)?, v(6, 2)?)))(),
        _ => None,
    };
    c.unwrap_or(ACC)
}

pub const ACC: Color32 = hex(0x3fb4ff);
pub const NAVY: Color32 = hex(0x050d1c);
pub const ICE: Color32 = hex(0x5fe0ff);
pub const AMBER: Color32 = hex(0xffd23a);
pub const MARS: Color32 = hex(0xff6a2f);
pub const OK: Color32 = hex(0x5cff9d);
pub const BAD: Color32 = hex(0xff5a6a);
pub const TXT: Color32 = hex(0xeaf3ff);
pub const DIM: Color32 = hex(0x8fa3bd);
pub const PAGE: Color32 = hex(0x020409);

/// Font faces. Weights match the woff2 files the old UI shipped.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Face {
    Orb700,
    Orb900,
    Raj500,
    Raj600,
    Raj700,
}

impl Face {
    fn name(self) -> &'static str {
        match self {
            Face::Orb700 => "orb700",
            Face::Orb900 => "orb900",
            Face::Raj500 => "raj500",
            Face::Raj600 => "raj600",
            Face::Raj700 => "raj700",
        }
    }
}

pub fn font(face: Face, size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(face.name().into()))
}

pub fn install_fonts(ctx: &egui::Context) {
    let mut defs = FontDefinitions::default();
    let fallbacks = defs.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    for (face, bytes) in [
        (Face::Orb700, assets::FONT_ORBITRON_700),
        (Face::Orb900, assets::FONT_ORBITRON_900),
        (Face::Raj500, assets::FONT_RAJDHANI_500),
        (Face::Raj600, assets::FONT_RAJDHANI_600),
        (Face::Raj700, assets::FONT_RAJDHANI_700),
    ] {
        defs.font_data.insert(face.name().into(), Arc::new(FontData::from_static(bytes)));
        // The subset fonts lack symbols (✓ ▶ ⬇ ·), so fall back to egui's bundled fonts.
        let mut chain = vec![face.name().to_string()];
        chain.extend(fallbacks.iter().cloned());
        defs.families.insert(FontFamily::Name(face.name().into()), chain);
    }
    // Plain egui widgets (text inputs) use Rajdhani too.
    defs.families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, Face::Raj600.name().into());
    ctx.set_fonts(defs);
}
