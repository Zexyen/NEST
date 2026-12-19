//! Localhost HTTP server for the NEST UI (tiny_http).

use crate::assets;
use crate::ini::ApiError;
use crate::launcher::{self, NestLauncher};
use crate::platform;
use serde_json::{json, Value};
use std::fs;
use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;
use subtle::ConstantTimeEq;
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

pub const MAX_BODY: usize = 128 * 1024;

pub struct NestServer {
    pub port: u16,
    pub token: String,
    pub launcher: Arc<NestLauncher>,
    pub exit: Arc<AtomicBool>,
    /// 0 = no relaunch, 1 = relaunch windowed, 2 = relaunch fullscreen (--kiosk)
    pub relaunch_fullscreen: Arc<AtomicU8>,
    /// Set when the UI asks to restart into a freshly installed NEST update.
    pub restart: Arc<AtomicBool>,
    server: Arc<Server>,
}

impl NestServer {
    pub fn bind(launcher: Arc<NestLauncher>, port: u16) -> Result<Arc<Self>, String> {
        let server = Server::http(("127.0.0.1", port))
            .map_err(|e| format!("Failed to bind 127.0.0.1:{port}: {e}"))?;
        let actual_port = server
            .server_addr()
            .to_ip()
            .map(|a| a.port())
            .ok_or_else(|| "Bound server has no TCP address".to_string())?;
        Ok(Arc::new(Self {
            port: actual_port,
            token: platform::generate_token(),
            launcher,
            exit: Arc::new(AtomicBool::new(false)),
            relaunch_fullscreen: Arc::new(AtomicU8::new(0)),
            restart: Arc::new(AtomicBool::new(false)),
            server: Arc::new(server),
        }))
    }

    pub fn spawn(self: &Arc<Self>) -> JoinHandle<()> {
        let srv = Arc::clone(self);
        thread::spawn(move || srv.serve())
    }

    pub fn shutdown(&self) {
        self.exit.store(true, Ordering::SeqCst);
        self.server.unblock();
    }

    fn serve(self: Arc<Self>) {
        while !self.exit.load(Ordering::SeqCst) {
            match self.server.recv_timeout(Duration::from_millis(120)) {
                Ok(Some(req)) => {
                    let srv = Arc::clone(&self);
                    thread::spawn(move || srv.handle_request(req));
                }
                Ok(None) => {}
                Err(_) => {
                    if self.exit.load(Ordering::SeqCst) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(20));
                }
            }
        }
    }

    fn handle_request(&self, mut req: Request) {
        let expected_a = format!("127.0.0.1:{}", self.port);
        let expected_b = format!("localhost:{}", self.port);
        let host = header_value(&req, "Host").unwrap_or("");
        if host != expected_a && host != expected_b {
            send_json(
                req,
                403,
                &json!({ "error": "NEST only answers on localhost." }),
            );
            return;
        }

        let method = req.method().clone();
        let raw_url = req.url().to_string();
        let path = raw_url.split('?').next().unwrap_or(&raw_url);

        // Unauthenticated GET for cover art (user override > data_dir/sidecar > embedded).
        if method == Method::Get {
            if let Some(game_id) = path.strip_prefix("/api/cover/") {
                self.serve_cover(req, game_id);
                return;
            }
            if let Some(game_id) = path.strip_prefix("/api/music/") {
                self.serve_music(req, game_id);
                return;
            }
        }

        if path.starts_with("/api/") {
            let tok = header_value(&req, "X-Affogato-Token").unwrap_or("");
            let valid: bool = tok.as_bytes().ct_eq(self.token.as_bytes()).into();
            if !valid {
                send_json(
                    req,
                    403,
                    &json!({ "error": "Missing or wrong launcher token." }),
                );
                return;
            }

            let is_known = is_known_route(&method, path);
            if !is_known {
                send_json(req, 404, &json!({ "error": "There's no such API call." }));
                return;
            }

            let body = if method == Method::Post {
                match read_json_body(&mut req) {
                    Ok(v) => v,
                    Err(err) => {
                        send_json(req, err.status, &json!({ "error": err.message }));
                        return;
                    }
                }
            } else {
                json!({})
            };

            let result = self.dispatch_route(&method, path, &body);
            match result {
                Ok(payload) => {
                    let should_exit = path == "/api/exit"
                        || path == "/api/nest/restart"
                        || (path == "/api/game/play"
                            && payload.get("ok").and_then(Value::as_bool) == Some(true));
                    send_json(req, 200, &payload);
                    if should_exit {
                        self.exit.store(true, Ordering::SeqCst);
                        self.server.unblock();
                    }
                }
                Err(err) => {
                    send_json(req, err.status, &json!({ "error": err.message }));
                }
            }
            return;
        }

        if method == Method::Get {
            if let Some((bytes, content_type)) = assets::static_asset(path) {
                if content_type.starts_with("text/html") {
                    let html = String::from_utf8_lossy(bytes).replace("{{TOKEN}}", &self.token);
                    send_bytes(req, 200, html.into_bytes(), content_type);
                } else {
                    send_bytes(req, 200, bytes.to_vec(), content_type);
                }
                return;
            }
        }

        send_json(req, 404, &json!({ "error": "Not found." }));
    }

    fn serve_cover(&self, req: Request, game_id: &str) {
        if !self.launcher.titles_by_id.contains_key(game_id) {
            send_json(req, 404, &json!({ "error": "Unknown game." }));
            return;
        }
        if let Some(path) = self.launcher.find_cover_file(game_id) {
            match fs::read(&path) {
                Ok(data) => {
                    send_bytes(req, 200, data, launcher::cover_mime(&path));
                    return;
                }
                Err(_) => {
                    send_json(req, 404, &json!({ "error": "Cover file unreadable." }));
                    return;
                }
            }
        }
        if let Some((data, mime)) = assets::bundled_cover(game_id) {
            send_bytes(req, 200, data.to_vec(), mime);
            return;
        }
        send_json(req, 404, &json!({ "error": "No custom cover." }));
    }

    fn serve_music(&self, req: Request, game_id: &str) {
        if !self.launcher.titles_by_id.contains_key(game_id) {
            send_json(req, 404, &json!({ "error": "Unknown game." }));
            return;
        }
        if let Some(path) = self.launcher.find_music_file(game_id) {
            match fs::read(&path) {
                Ok(data) => {
                    send_bytes(req, 200, data, launcher::music_mime(&path));
                    return;
                }
                Err(_) => {
                    send_json(req, 404, &json!({ "error": "Music file unreadable." }));
                    return;
                }
            }
        }
        if let Some((data, mime)) = assets::bundled_music(game_id) {
            send_bytes(req, 200, data.to_vec(), mime);
            return;
        }
        send_json(req, 404, &json!({ "error": "No preview track." }));
    }

    fn dispatch_route(
        &self,
        method: &Method,
        path: &str,
        body: &Value,
    ) -> Result<Value, ApiError> {
        let l = &self.launcher;
        match (method, path) {
            (Method::Get, "/api/state") => Ok(l.state()),
            (Method::Post, "/api/releases/check") => l.check_releases(body),
            (Method::Post, "/api/game/install") => l.install_game(body),
            (Method::Post, "/api/game/install/cancel") => l.cancel_install(body),
            (Method::Post, "/api/game/release/open") => l.open_release_page(body),
            (Method::Post, "/api/game/play") => l.play_game(body),
            (Method::Post, "/api/game/disc") => l.set_disc(body),
            (Method::Post, "/api/game/disc/browse") => l.browse_disc(body),
            (Method::Post, "/api/game/cover") => l.set_cover(body),
            (Method::Post, "/api/game/cover/browse") => l.browse_cover(body),
            (Method::Post, "/api/game/cover/reset") => l.reset_cover(body),
            (Method::Post, "/api/game/exe") => l.set_exe(body),
            (Method::Post, "/api/game/exe/browse") => l.browse_exe(body),
            (Method::Post, "/api/game/open") => l.open_game_path(body),
            (Method::Post, "/api/game/clear-cache") => l.clear_shader_cache(body),
            (Method::Post, "/api/game/settings") => l.set_game_setting(body),
            (Method::Post, "/api/game/settings/defaults") => l.reset_game_tab(body),
            (Method::Post, "/api/game/settings/mode") => l.set_game_settings_mode(body),
            (Method::Post, "/api/settings/unified") => l.set_unified_setting(body),
            (Method::Post, "/api/settings/unified/defaults") => l.reset_unified_tab(body),
            (Method::Post, "/api/settings/unified/sync") => l.sync_all_games(),
            (Method::Post, "/api/disc-folder") => l.set_disc_folder(body),
            (Method::Post, "/api/disc-folder/browse") => Ok(l.browse_disc_folder()),
            (Method::Post, "/api/disc-folder/scan") => l.scan_disc_folder(body),
            (Method::Post, "/api/window/fullscreen") => {
                let on = body.get("fullscreen").and_then(Value::as_bool).unwrap_or(false);
                self.relaunch_fullscreen
                    .store(if on { 2 } else { 1 }, Ordering::SeqCst);
                Ok(json!({ "ok": true, "fullscreen": on }))
            }
            (Method::Post, "/api/exit") => Ok(json!({ "ok": true })),
            (Method::Post, "/api/nest/update/check") => {
                l.self_update.check();
                Ok(json!({ "ok": true }))
            }
            (Method::Post, "/api/nest/update/install") => l
                .self_update
                .install()
                .map(|()| json!({ "ok": true }))
                .map_err(|e| ApiError::new(409, e)),
            (Method::Post, "/api/nest/restart") => {
                if !l.self_update.ready_to_restart() {
                    return Err(ApiError::new(409, "No NEST update is waiting for a restart."));
                }
                if l.downloads_busy() {
                    return Err(ApiError::new(409, "Wait for game downloads to finish before restarting."));
                }
                self.restart.store(true, Ordering::SeqCst);
                Ok(json!({ "ok": true }))
            }
            _ => Err(ApiError::new(404, "There's no such API call.")),
        }
    }
}

fn is_known_route(method: &Method, path: &str) -> bool {
    matches!(
        (method, path),
        (Method::Get, "/api/state")
            | (Method::Post, "/api/releases/check")
            | (Method::Post, "/api/game/install")
            | (Method::Post, "/api/game/install/cancel")
            | (Method::Post, "/api/game/release/open")
            | (Method::Post, "/api/game/play")
            | (Method::Post, "/api/game/disc")
            | (Method::Post, "/api/game/disc/browse")
            | (Method::Post, "/api/game/cover")
            | (Method::Post, "/api/game/cover/browse")
            | (Method::Post, "/api/game/cover/reset")
            | (Method::Post, "/api/game/exe")
            | (Method::Post, "/api/game/exe/browse")
            | (Method::Post, "/api/game/open")
            | (Method::Post, "/api/game/clear-cache")
            | (Method::Post, "/api/game/settings")
            | (Method::Post, "/api/game/settings/defaults")
            | (Method::Post, "/api/game/settings/mode")
            | (Method::Post, "/api/settings/unified")
            | (Method::Post, "/api/settings/unified/defaults")
            | (Method::Post, "/api/settings/unified/sync")
            | (Method::Post, "/api/disc-folder")
            | (Method::Post, "/api/disc-folder/browse")
            | (Method::Post, "/api/disc-folder/scan")
            | (Method::Post, "/api/window/fullscreen")
            | (Method::Post, "/api/exit")
            | (Method::Post, "/api/nest/update/check")
            | (Method::Post, "/api/nest/update/install")
            | (Method::Post, "/api/nest/restart")
    )
}

fn header_value<'a>(req: &'a Request, name: &str) -> Option<&'a str> {
    req.headers()
        .iter()
        .find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name))
        .map(|h| h.value.as_str())
}

fn read_json_body(req: &mut Request) -> Result<Value, ApiError> {
    if let Some(len_str) = req.headers().iter().find(|h| h.field.equiv("Content-Length")).map(|h| h.value.as_str()) {
        let len: isize = len_str
            .trim()
            .parse()
            .map_err(|_| ApiError::new(400, "Bad Content-Length."))?;
        if len < 0 || (len as usize) > MAX_BODY {
            return Err(ApiError::new(413, "The request is too large."));
        }
    }

    let mut buf = Vec::new();
    let reader = req.as_reader();
    reader
        .take((MAX_BODY + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|_| ApiError::new(400, "Could not read request body."))?;
    if buf.len() > MAX_BODY {
        return Err(ApiError::new(413, "The request is too large."));
    }
    if buf.is_empty() {
        return Ok(json!({}));
    }
    let val: Value = serde_json::from_slice(&buf)
        .map_err(|_| ApiError::new(400, "The request isn't valid JSON."))?;
    if !val.is_object() {
        return Err(ApiError::new(400, "The request must be a JSON object."));
    }
    Ok(val)
}

fn send_json(req: Request, status: u16, payload: &Value) {
    let data = serde_json::to_vec(payload).unwrap_or_else(|_| b"{}".to_vec());
    send_bytes(req, status, data, "application/json");
}

fn send_bytes(req: Request, status: u16, data: Vec<u8>, content_type: &str) {
    let mut resp = Response::from_data(data).with_status_code(StatusCode(status));
    if let Ok(h) = Header::from_bytes(&b"Content-Type"[..], content_type.as_bytes()) {
        resp = resp.with_header(h);
    }
    if let Ok(h) = Header::from_bytes(&b"Cache-Control"[..], &b"no-store"[..]) {
        resp = resp.with_header(h);
    }
    if let Ok(h) = Header::from_bytes(&b"X-Content-Type-Options"[..], &b"nosniff"[..]) {
        resp = resp.with_header(h);
    }
    if let Ok(h) = Header::from_bytes(&b"Server"[..], &b"NestAffogato"[..]) {
        resp = resp.with_header(h);
    }
    let _ = req.respond(resp);
}
