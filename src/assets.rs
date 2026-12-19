//! Embedded UI assets, catalog, settings schema, covers, and preview music.

pub const CATALOG_JSON: &str = include_str!("../assets/catalog.json");
pub const SETTINGS_JSON: &str = include_str!("../assets/settings.json");

pub fn static_asset(path: &str) -> Option<(&'static [u8], &'static str)> {
    match path {
        "/" | "/index.html" => Some((
            include_bytes!("../assets/ui/index.html"),
            "text/html; charset=utf-8",
        )),
        "/covers.js" => Some((
            include_bytes!("../assets/ui/covers.js"),
            "application/javascript; charset=utf-8",
        )),
        "/fontsvar.js" => Some((
            include_bytes!("../assets/ui/fontsvar.js"),
            "application/javascript; charset=utf-8",
        )),
        "/img/phobos-patch.png" => Some((
            include_bytes!("../assets/ui/img/phobos-patch.png"),
            "image/png",
        )),
        "/img/deimos-patch.png" => Some((
            include_bytes!("../assets/ui/img/deimos-patch.png"),
            "image/png",
        )),
        "/fonts/orbitron-700.woff2" => Some((
            include_bytes!("../assets/ui/fonts/orbitron-700.woff2"),
            "font/woff2",
        )),
        "/fonts/orbitron-900.woff2" => Some((
            include_bytes!("../assets/ui/fonts/orbitron-900.woff2"),
            "font/woff2",
        )),
        "/fonts/rajdhani-500.woff2" => Some((
            include_bytes!("../assets/ui/fonts/rajdhani-500.woff2"),
            "font/woff2",
        )),
        "/fonts/rajdhani-600.woff2" => Some((
            include_bytes!("../assets/ui/fonts/rajdhani-600.woff2"),
            "font/woff2",
        )),
        "/fonts/rajdhani-700.woff2" => Some((
            include_bytes!("../assets/ui/fonts/rajdhani-700.woff2"),
            "font/woff2",
        )),
        "/icon.svg" => Some((include_bytes!("../packaging/nest.svg"), "image/svg+xml")),
        "/icon.png" => Some((include_bytes!("../packaging/nest.png"), "image/png")),
        "/favicon.ico" => Some((include_bytes!("../packaging/nest.ico"), "image/x-icon")),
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
        "nx" => Some((include_bytes!("../assets/ui/covers/nx.webp"), "image/webp")),
        "ff" => Some((include_bytes!("../assets/ui/covers/ff.webp"), "image/webp")),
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
        "nx" => Some((include_bytes!("../assets/ui/music/nx.ogg"), "audio/ogg")),
        "nb" => Some((include_bytes!("../assets/ui/music/nb.ogg"), "audio/ogg")),
        "ff" => Some((include_bytes!("../assets/ui/music/ff.ogg"), "audio/ogg")),
        "lr" => Some((include_bytes!("../assets/ui/music/lr.ogg"), "audio/ogg")),
        _ => None,
    }
}
