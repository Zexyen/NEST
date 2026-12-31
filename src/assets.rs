//! Embedded catalog, settings schema, fonts, images, covers and preview music.

pub const CATALOG_JSON: &str = include_str!("../assets/catalog.json");
pub const SETTINGS_JSON: &str = include_str!("../assets/settings.json");

pub const FONT_ORBITRON_700: &[u8] = include_bytes!("../assets/fonts/orbitron-700.ttf");
pub const FONT_ORBITRON_900: &[u8] = include_bytes!("../assets/fonts/orbitron-900.ttf");
pub const FONT_RAJDHANI_500: &[u8] = include_bytes!("../assets/fonts/rajdhani-500.ttf");
pub const FONT_RAJDHANI_600: &[u8] = include_bytes!("../assets/fonts/rajdhani-600.ttf");
pub const FONT_RAJDHANI_700: &[u8] = include_bytes!("../assets/fonts/rajdhani-700.ttf");

pub const ICON_PNG: &[u8] = include_bytes!("../packaging/nest.png");
pub const NEST_LOGO_PNG: &[u8] = include_bytes!("../assets/ui/img/nest-logo.png");

pub fn bundled_icon(icon_path: &str) -> Option<(&'static str, &'static [u8])> {
    match icon_path {
        "/img/undercity-icon.png" => Some(("undercity-icon", include_bytes!("../assets/ui/img/undercity-icon.png"))),
        "/img/catacomb-icon.png" => Some(("catacomb-icon", include_bytes!("../assets/ui/img/catacomb-icon.png"))),
        "/img/coliseum-icon.png" => Some(("coliseum-icon", include_bytes!("../assets/ui/img/coliseum-icon.png"))),
        "/img/phobos-icon.png" => Some(("phobos-icon", include_bytes!("../assets/ui/img/phobos-icon.png"))),
        "/img/deimos-icon.png" => Some(("deimos-icon", include_bytes!("../assets/ui/img/deimos-icon.png"))),
        "/img/layered-icon.png" => Some(("layered-icon", include_bytes!("../assets/ui/img/layered-icon.png"))),
        "/img/open-sky-icon.png" => Some(("open-sky-icon", include_bytes!("../assets/ui/img/open-sky-icon.png"))),
        "/img/gauntlet-icon.png" => Some(("gauntlet-icon", include_bytes!("../assets/ui/img/gauntlet-icon.png"))),
        "/img/circuit-icon.png" => Some(("circuit-icon", include_bytes!("../assets/ui/img/circuit-icon.png"))),
        "/img/zero-hour-icon.png" => Some(("zero-hour-icon", include_bytes!("../assets/ui/img/zero-hour-icon.png"))),
        "/img/lynx-icon.png" => Some(("lynx-icon", include_bytes!("../assets/ui/img/lynx-icon.png"))),
        "/img/venide-icon.png" => Some(("venide-icon", include_bytes!("../assets/ui/img/venide-icon.png"))),
        _ => None,
    }
}

pub fn bundled_cover(game_id: &str) -> Option<(&'static [u8], &'static str)> {
    match game_id {
        "ac1" => Some((include_bytes!("../assets/ui/covers/ac1.webp"), "image/webp")),
        "ac2" => Some((include_bytes!("../assets/ui/covers/ac2.webp"), "image/webp")),
        "aa" => Some((include_bytes!("../assets/ui/covers/aa.webp"), "image/webp")),
        "ac3" => Some((include_bytes!("../assets/ui/covers/ac3.webp"), "image/webp")),
        "sl" => Some((include_bytes!("../assets/ui/covers/sl.webp"), "image/webp")),
        "nb" => Some((include_bytes!("../assets/ui/covers/nb.webp"), "image/webp")),
        "lr" => Some((include_bytes!("../assets/ui/covers/lr.webp"), "image/webp")),
        "pp" => Some((include_bytes!("../assets/ui/covers/pp.webp"), "image/webp")),
        "moa" => Some((include_bytes!("../assets/ui/covers/moa.webp"), "image/webp")),
        "nx" | "nxr" => Some((include_bytes!("../assets/ui/covers/nx.webp"), "image/webp")),
        "ff" => Some((include_bytes!("../assets/ui/covers/ff.webp"), "image/webp")),
        "ac4" => Some((include_bytes!("../assets/ui/covers/ac4.webp"), "image/webp")),
        "fa" => Some((include_bytes!("../assets/ui/covers/fa.webp"), "image/webp")),
        "ac5" => Some((include_bytes!("../assets/ui/covers/ac5.webp"), "image/webp")),
        "vd" => Some((include_bytes!("../assets/ui/covers/vd.webp"), "image/webp")),
        _ => None,
    }
}

pub fn bundled_music(game_id: &str) -> Option<(&'static [u8], &'static str)> {
    match game_id {
        "ac1" => Some((include_bytes!("../assets/ui/music/ac1.ogg"), "audio/ogg")),
        "pp" => Some((include_bytes!("../assets/ui/music/pp.ogg"), "audio/ogg")),
        "moa" => Some((include_bytes!("../assets/ui/music/moa.ogg"), "audio/ogg")),
        "ac2" => Some((include_bytes!("../assets/ui/music/ac2.ogg"), "audio/ogg")),
        "aa" => Some((include_bytes!("../assets/ui/music/aa.ogg"), "audio/ogg")),
        "ac3" => Some((include_bytes!("../assets/ui/music/ac3.ogg"), "audio/ogg")),
        "sl" => Some((include_bytes!("../assets/ui/music/sl.ogg"), "audio/ogg")),
        "nx" | "nxr" => Some((include_bytes!("../assets/ui/music/nx.ogg"), "audio/ogg")),
        "nb" => Some((include_bytes!("../assets/ui/music/nb.ogg"), "audio/ogg")),
        "ff" => Some((include_bytes!("../assets/ui/music/ff.ogg"), "audio/ogg")),
        "lr" => Some((include_bytes!("../assets/ui/music/lr.ogg"), "audio/ogg")),
        "ac4" => Some((include_bytes!("../assets/ui/music/ac4.ogg"), "audio/ogg")),
        "fa" => Some((include_bytes!("../assets/ui/music/fa.ogg"), "audio/ogg")),
        "ac5" => Some((include_bytes!("../assets/ui/music/ac5.ogg"), "audio/ogg")),
        "vd" => Some((include_bytes!("../assets/ui/music/vd.ogg"), "audio/ogg")),
        _ => None,
    }
}
