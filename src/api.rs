//! In-process API: the routes the old HTTP UI called, now invoked directly by the native GUI.

use crate::assets;
use crate::ini::ApiError;
use crate::launcher::NestLauncher;
use serde_json::{json, Value};
use std::fs;
use std::sync::Arc;

/// Run one launcher route (e.g. "game/disc") with a JSON body, as the old `/api/<path>` did.
pub fn dispatch(l: &Arc<NestLauncher>, path: &str, body: &Value) -> Result<Value, ApiError> {
    match path {
        "state" => Ok(l.state()),
        "releases/check" => l.check_releases(body),
        "game/install" => l.install_game(body),
        "game/install/cancel" => l.cancel_install(body),
        "game/release/open" => l.open_release_page(body),
        "game/play" => l.play_game(body),
        "game/disc" => l.set_disc(body),
        "game/disc/browse" => l.browse_disc(body),
        "game/cover" => l.set_cover(body),
        "game/cover/browse" => l.browse_cover(body),
        "game/cover/reset" => l.reset_cover(body),
        "game/exe" => l.set_exe(body),
        "game/exe/browse" => l.browse_exe(body),
        "game/open" => l.open_game_path(body),
        "game/clear-cache" => l.clear_shader_cache(body),
        "game/settings" => l.set_game_setting(body),
        "game/settings/defaults" => l.reset_game_tab(body),
        "game/settings/mode" => l.set_game_settings_mode(body),
        "settings/unified" => l.set_unified_setting(body),
        "settings/unified/defaults" => l.reset_unified_tab(body),
        "settings/unified/sync" => l.sync_all_games(),
        "disc-folder" => l.set_disc_folder(body),
        "disc-folder/browse" => Ok(l.browse_disc_folder()),
        "disc-folder/scan" => l.scan_disc_folder(body),
        "nest/update/check" => {
            l.self_update.check();
            Ok(json!({ "ok": true }))
        }
        "nest/update/install" => l
            .self_update
            .install()
            .map(|()| json!({ "ok": true }))
            .map_err(|e| ApiError::new(409, e)),
        "nest/restart" => {
            if !l.self_update.ready_to_restart() {
                return Err(ApiError::new(409, "No NEST update is waiting for a restart."));
            }
            if l.downloads_busy() {
                return Err(ApiError::new(409, "Wait for game downloads to finish before restarting."));
            }
            Ok(json!({ "ok": true }))
        }
        _ => Err(ApiError::new(404, "There's no such API call.")),
    }
}

/// Cover art bytes for a title: the user's override file first, then the bundled cover.
pub fn cover_bytes(l: &NestLauncher, game_id: &str) -> Option<Vec<u8>> {
    if let Some(path) = l.find_cover_file(game_id) {
        return fs::read(path).ok();
    }
    assets::bundled_cover(game_id).map(|(b, _)| b.to_vec())
}

/// Preview music bytes for a title: the user's override file first, then the bundled track.
#[cfg(test)]
pub fn music_bytes(l: &NestLauncher, game_id: &str) -> Option<Vec<u8>> {
    if let Some(path) = l.find_music_file(game_id) {
        return fs::read(path).ok();
    }
    assets::bundled_music(game_id).map(|(b, _)| b.to_vec())
}
