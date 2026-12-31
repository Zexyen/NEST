//! Affogato / ps2-port-engine compatible `pc_settings.ini` reader, formatter, and validator.

use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;

pub const HEADER: &str = "# The PC port's settings (PC SETTINGS in the main menu).\n";

#[derive(Debug, Clone)]
pub struct ApiError {
    /// HTTP-style code (404, 409...); the GUI only shows `message`, tests check this.
    #[cfg_attr(not(test), allow(dead_code))]
    pub status: u16,
    pub message: String,
}

impl ApiError {
    pub fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ApiError {}

pub fn trim_ws(s: &str) -> &str {
    s.trim_matches(|c| matches!(c, ' ' | '\t' | '\r' | '\n'))
}

pub fn parse_ini(data: &[u8]) -> BTreeMap<String, String> {
    let text = String::from_utf8_lossy(data);
    let mut values = BTreeMap::new();
    for (n, raw_line) in text.split('\n').enumerate() {
        let mut line = raw_line;
        if n == 0 {
            if let Some(stripped) = line.strip_prefix('\u{feff}') {
                line = stripped;
            }
        }
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, val)) = line.split_once('=') {
            let k = trim_ws(key);
            if !k.is_empty() {
                values.insert(k.to_string(), trim_ws(val).to_string());
            }
        }
    }
    values
}

pub fn format_ini(values: &BTreeMap<String, String>, platform: &str) -> Vec<u8> {
    let nl = if platform == "windows" { "\r\n" } else { "\n" };
    let mut out = String::new();
    out.push_str(HEADER.trim_end_matches('\n'));
    out.push_str(nl);
    // BTreeMap iterates keys sorted by UTF-8 bytes, matching Python's sorted(..., key=encode)
    for (k, v) in values {
        out.push_str(k);
        out.push('=');
        out.push_str(v);
        out.push_str(nl);
    }
    out.into_bytes()
}

pub fn read_settings(path: &Path) -> BTreeMap<String, String> {
    match fs::read(path) {
        Ok(bytes) => parse_ini(&bytes),
        Err(_) => BTreeMap::new(),
    }
}

pub fn write_settings(path: &Path, values: &BTreeMap<String, String>) -> std::io::Result<()> {
    let platform = crate::platform::PLATFORM;
    write_settings_for_platform(path, values, platform)
}

pub fn write_settings_for_platform(
    path: &Path,
    values: &BTreeMap<String, String>,
    platform: &str,
) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;
    let data = format_ini(values, platform);
    let mut nonce = [0u8; 8];
    let _ = getrandom::getrandom(&mut nonce);
    let hex: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
    let tmp = dir.join(format!(".pc_settings.{hex}.tmp"));
    let write_res = (|| {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(&data)?;
        f.sync_all()?;
        Ok::<(), std::io::Error>(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

/// Whether a catalog row is shared across games via Unified Settings (everything else is per-game).
pub fn is_unified_row(row: &Value) -> bool {
    row.get("unified").and_then(Value::as_bool).unwrap_or(false)
        && !row.get("per_game_only").and_then(Value::as_bool).unwrap_or(false)
}

/// Whether a title's port knows a setting. `supported_settings` lists the keys, a `*` at the end takes any ending.
pub fn supports_setting(title: &Value, key: &str) -> bool {
    title.get("supported_settings").and_then(Value::as_array).is_none_or(|keys| {
        keys.iter()
            .filter_map(Value::as_str)
            .any(|k| k.strip_suffix('*').map_or(k == key, |prefix| key.starts_with(prefix)))
    })
}

/// The values of a choice that a title's port can do, if it can't do them all.
pub fn supported_values<'a>(title: &'a Value, key: &str) -> Option<&'a Vec<Value>> {
    let field = match key {
        "controller_layout" => "supported_controller_layouts",
        "audio_mode" => "supported_audio_modes",
        "resolution" => "supported_resolutions",
        _ => return None,
    };
    title.get(field)?.as_array()
}

pub fn catalog_rows<'a>(catalog: &'a Value, platform: &str) -> BTreeMap<String, &'a Value> {
    let mut out = BTreeMap::new();
    if let Some(tabs) = catalog.get("tabs").and_then(Value::as_array) {
        for tab in tabs {
            if let Some(rows) = tab.get("rows").and_then(Value::as_array) {
                for row in rows {
                    let allowed = match row.get("platforms").and_then(Value::as_array) {
                        Some(plats) => plats.iter().any(|p| p.as_str() == Some(platform)),
                        None => true,
                    };
                    if allowed {
                        if let Some(key) = row.get("key").and_then(Value::as_str) {
                            out.insert(key.to_string(), row);
                        }
                    }
                }
            }
        }
    }
    out
}

pub fn validate_setting(catalog: &Value, key: Option<&str>, value: Option<&Value>, platform: &str) -> Result<(), ApiError> {
    let key = match key {
        Some(k) => k,
        None => return Err(ApiError::new(400, "There's no setting called None.")),
    };
    let rows = catalog_rows(catalog, platform);
    let row = match rows.get(key) {
        Some(r) => *r,
        None => return Err(ApiError::new(400, format!("There's no setting called '{key}'."))),
    };
    let val = match value {
        None | Some(Value::Null) => return Ok(()),
        Some(v) => v,
    };
    let s = match val.as_str() {
        Some(s) => s,
        None => return Err(ApiError::new(400, "A setting's value must be one line of text.")),
    };
    if s.contains('\r') || s.contains('\n') || s.contains('\0') {
        return Err(ApiError::new(400, "A setting's value must be one line of text."));
    }
    let kind = row.get("kind").and_then(Value::as_str).unwrap_or("");
    let label = row.get("label").and_then(Value::as_str).unwrap_or(key);
    if kind == "choice" {
        let valid = row
            .get("values")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().any(|v| v.as_str() == Some(s)))
            .unwrap_or(false);
        if !valid {
            return Err(ApiError::new(400, format!("{label} can't be '{s}'.")));
        }
    } else if kind == "slider" {
        let min = row.get("min").and_then(Value::as_i64).unwrap_or(0);
        let max = row.get("max").and_then(Value::as_i64).unwrap_or(0);
        let step = row.get("step").and_then(Value::as_i64).unwrap_or(1).max(1);
        let parsed = if s.is_empty() {
            None
        } else {
            let digits = s.strip_prefix('-').unwrap_or(s);
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                s.parse::<i64>().ok()
            } else {
                None
            }
        };
        match parsed {
            Some(n) if n >= min && n <= max && (n - min) % step == 0 => {}
            _ => {
                return Err(ApiError::new(
                    400,
                    format!("{label} must be a whole number from {min} to {max} in steps of {step}."),
                ));
            }
        }
    } else if kind == "key" && s != "NONE" {
        let valid = catalog
            .get("key_names")
            .and_then(Value::as_object)
            .map(|map| map.values().any(|v| v.as_str() == Some(s)))
            .unwrap_or(false);
        if !valid {
            return Err(ApiError::new(400, format!("'{s}' isn't a key the game can use.")));
        }
    }
    Ok(())
}
