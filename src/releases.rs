//! GitHub release version comparison, asset selection, safe HTTPS download, and rollback installer.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

fn strip_v(version: &str) -> &str {
    let t = version.trim();
    if let Some(rest) = t.strip_prefix('v').or_else(|| t.strip_prefix('V')) {
        rest
    } else {
        t
    }
}

fn stage_rank(s: &str) -> u8 {
    match s {
        "dev" => 0,
        "alpha" | "a" => 1,
        "beta" | "b" => 2,
        "rc" => 3,
        _ => 4,
    }
}

fn parse_nums(core: &str) -> Vec<u64> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in core.chars() {
        if ch.is_ascii_digit() {
            cur.push(ch);
        } else if !cur.is_empty() {
            if let Ok(n) = cur.parse::<u64>() {
                out.push(n);
            }
            cur.clear();
        }
    }
    if !cur.is_empty() {
        if let Ok(n) = cur.parse::<u64>() {
            out.push(n);
        }
    }
    out
}

enum PreToken {
    Num(u64),
    Alpha(String),
}

fn split_prerelease(pre: &str) -> Vec<PreToken> {
    let mut tokens = Vec::new();
    let mut chars = pre.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_ascii_digit() {
            let mut s = String::new();
            while let Some(&d) = chars.peek() {
                if d.is_ascii_digit() {
                    s.push(d);
                    chars.next();
                } else {
                    break;
                }
            }
            tokens.push(PreToken::Num(s.parse().unwrap_or(0)));
        } else if c.is_ascii_alphabetic() {
            let mut s = String::new();
            while let Some(&a) = chars.peek() {
                if a.is_ascii_alphabetic() {
                    s.push(a.to_ascii_lowercase());
                    chars.next();
                } else {
                    break;
                }
            }
            tokens.push(PreToken::Alpha(s));
        } else {
            chars.next();
        }
    }
    tokens
}

pub fn compare_versions(a: &str, b: &str) -> i32 {
    let split_ver = |raw: &str| {
        let no_build = strip_v(raw).split('+').next().unwrap_or("");
        match no_build.split_once('-') {
            Some((core, pre)) => (parse_nums(core), pre.to_string()),
            None => (parse_nums(no_build), String::new()),
        }
    };
    let (na, pa) = split_ver(a);
    let (nb, pb) = split_ver(b);
    for i in 0..na.len().max(nb.len()) {
        let x = *na.get(i).unwrap_or(&0);
        let y = *nb.get(i).unwrap_or(&0);
        if x != y {
            return if x < y { -1 } else { 1 };
        }
    }
    if pa.is_empty() && pb.is_empty() {
        return 0;
    }
    if pa.is_empty() {
        return 1;
    }
    if pb.is_empty() {
        return -1;
    }
    let ta = split_prerelease(&pa);
    let tb = split_prerelease(&pb);
    for (xa, xb) in ta.iter().zip(tb.iter()) {
        match (xa, xb) {
            (PreToken::Num(va), PreToken::Num(vb)) => {
                if va != vb {
                    return if va < vb { -1 } else { 1 };
                }
            }
            (PreToken::Num(_), PreToken::Alpha(_)) => return -1,
            (PreToken::Alpha(_), PreToken::Num(_)) => return 1,
            (PreToken::Alpha(sa), PreToken::Alpha(sb)) => {
                let ra = stage_rank(sa);
                let rb = stage_rank(sb);
                if ra != rb {
                    return if ra < rb { -1 } else { 1 };
                }
                if sa != sb {
                    return if sa < sb { -1 } else { 1 };
                }
            }
        }
    }
    if ta.len() != tb.len() {
        return if ta.len() < tb.len() { -1 } else { 1 };
    }
    0
}

pub fn preferred_asset_names(release_name: &str, version: &str, platform: &str) -> Vec<String> {
    let base = format!("{release_name}-{}", strip_v(version));
    match platform {
        "windows" => vec![format!("{base}-windows-x64.zip")],
        "linux" => vec![
            format!("{base}-linux-x64.tar.gz"),
            format!("{base}-linux-x64.AppImage"),
        ],
        "linux-appimage" => vec![format!("{base}-linux-x64.AppImage")],
        _ => Vec::new(),
    }
}

pub fn package_label(platform: &str) -> &'static str {
    match platform {
        "windows" => "Windows x64 (.zip)",
        "linux" => "Linux x64 (.tar.gz / .AppImage)",
        _ => "Unsupported platform",
    }
}

pub fn parse_sha256sums(text: &str, filename: &str) -> String {
    for raw in text.lines() {
        let line = raw.trim();
        if line.len() < 66 {
            continue;
        }
        let digest = &line[..64];
        if !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let sep = line.as_bytes()[64];
        if sep != b' ' && sep != b'\t' {
            continue;
        }
        let mut name = line[65..].trim();
        if let Some(s) = name.strip_prefix('*') {
            name = s;
        }
        if let Some(s) = name.strip_prefix("./") {
            name = s;
        }
        if name == filename {
            return digest.to_ascii_lowercase();
        }
    }
    String::new()
}

pub fn extract_release_notes(notes: &str, max_lines: usize) -> Vec<String> {
    let mut out = Vec::new();
    for raw in notes.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let mut clean = line.trim_start_matches('#').trim().to_string();
        if clean.is_empty() {
            continue;
        }
        if let Some(rest) = clean.strip_prefix("- ").or_else(|| clean.strip_prefix("* ")) {
            clean = format!("\u{2022} {}", rest.trim());
        }
        out.push(clean);
        if out.len() >= max_lines {
            break;
        }
    }
    out
}

pub fn is_safe_archive_member(name: &str) -> bool {
    let entry = name.trim();
    if entry.is_empty() {
        return true;
    }
    if entry.starts_with('/') || entry.starts_with('\\') {
        return false;
    }
    let bytes = entry.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' {
        return false;
    }
    !entry.split(['/', '\\']).any(|seg| seg == "..")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseInfo {
    pub tag: String,
    pub version: String,
    pub title: String,
    pub page_url: String,
    pub published_at: String,
    pub notes: Vec<String>,
    pub prerelease: bool,
    pub asset_name: Option<String>,
    pub download_url: Option<String>,
    pub asset_api_url: Option<String>,
    pub size: u64,
    pub sha256: String,
    pub checksums_url: Option<String>,
    pub checksums_api: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SelectedRelease {
    pub current_version: String,
    pub release: Option<ReleaseInfo>,
    pub update_available: bool,
}

pub fn select_release(
    releases: &[Value],
    current_version: &str,
    release_name: &str,
    platform: &str,
) -> SelectedRelease {
    let cur = strip_v(current_version).to_string();
    let mut best_any: Option<ReleaseInfo> = None;
    let mut best_with_asset: Option<ReleaseInfo> = None;

    for rel in releases {
        let Some(obj) = rel.as_object() else { continue };
        if obj.get("draft").and_then(Value::as_bool).unwrap_or(false) {
            continue;
        }
        let Some(tag) = obj.get("tag_name").and_then(Value::as_str) else { continue };
        let ver = strip_v(tag);
        if ver.is_empty() {
            continue;
        }
        let wants = preferred_asset_names(release_name, ver, platform);
        let mut info = ReleaseInfo {
            tag: tag.to_string(),
            version: ver.to_string(),
            title: obj
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(tag)
                .to_string(),
            page_url: obj.get("html_url").and_then(Value::as_str).unwrap_or("").to_string(),
            published_at: obj
                .get("published_at")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            notes: extract_release_notes(obj.get("body").and_then(Value::as_str).unwrap_or(""), 8),
            prerelease: obj.get("prerelease").and_then(Value::as_bool).unwrap_or(false),
            asset_name: None,
            download_url: None,
            asset_api_url: None,
            size: 0,
            sha256: String::new(),
            checksums_url: None,
            checksums_api: None,
        };

        let mut assets_by_name: HashMap<&str, &Value> = HashMap::new();
        if let Some(assets) = obj.get("assets").and_then(Value::as_array) {
            for asset in assets {
                let Some(aobj) = asset.as_object() else { continue };
                let Some(aname) = aobj.get("name").and_then(Value::as_str) else { continue };
                let Some(dl) = aobj.get("browser_download_url").and_then(Value::as_str) else { continue };
                if aname == "SHA256SUMS.txt" {
                    info.checksums_url = Some(dl.to_string());
                    info.checksums_api = aobj.get("url").and_then(Value::as_str).map(String::from);
                }
                assets_by_name.insert(aname, asset);
            }
        }

        for want in &wants {
            if let Some(chosen) = assets_by_name.get(want.as_str()) {
                info.asset_name = chosen.get("name").and_then(Value::as_str).map(String::from);
                info.download_url = chosen
                    .get("browser_download_url")
                    .and_then(Value::as_str)
                    .map(String::from);
                info.asset_api_url = chosen.get("url").and_then(Value::as_str).map(String::from);
                info.size = chosen.get("size").and_then(Value::as_u64).unwrap_or(0);
                if let Some(digest) = chosen.get("digest").and_then(Value::as_str) {
                    if let Some(hex) = digest.strip_prefix("sha256:") {
                        info.sha256 = hex.to_ascii_lowercase();
                    }
                }
                break;
            }
        }

        if best_any
            .as_ref()
            .is_none_or(|b| compare_versions(&info.version, &b.version) > 0)
        {
            best_any = Some(info.clone());
        }
        if info.download_url.is_some()
            && best_with_asset
                .as_ref()
                .is_none_or(|b| compare_versions(&info.version, &b.version) > 0)
        {
            best_with_asset = Some(info);
        }
    }

    let chosen = match (&best_with_asset, &best_any) {
        (Some(wa), Some(a)) if compare_versions(&wa.version, &a.version) >= 0 => best_with_asset,
        (Some(_), None) => best_with_asset,
        _ => best_any,
    };
    let update_available = chosen
        .as_ref()
        .is_some_and(|c| cur.is_empty() || compare_versions(&c.version, &cur) > 0);
    SelectedRelease {
        current_version: cur,
        release: chosen,
        update_available,
    }
}

pub fn is_https_url(url: &str) -> bool {
    if url.contains(['\r', '\n', '\0']) {
        return false;
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    !host.is_empty()
}

fn url_host(url: &str) -> &str {
    url.strip_prefix("https://")
        .unwrap_or(url)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("")
}

pub fn github_get<F>(
    url: &str,
    user_agent: &str,
    api_json: bool,
    timeout_secs: u64,
    token: &str,
    cancel: Option<&AtomicBool>,
    mut on_chunk: F,
) -> Result<(), String>
where
    F: FnMut(&[u8], u64),
{
    if !is_https_url(url) {
        return Err("Refused non-HTTPS URL.".into());
    }

    // Manual redirect handling so we enforce HTTPS-only and strip Authorization off api.github.com.
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(timeout_secs))
        .redirects(0)
        .build();

    let mut current_url = url.to_string();
    let mut hops = 0;
    let resp = loop {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Err("Download cancelled.".into());
        }
        let mut req = agent
            .get(&current_url)
            .set("User-Agent", user_agent)
            .set(
                "Accept",
                if api_json {
                    "application/vnd.github+json"
                } else {
                    "application/octet-stream"
                },
            );
        if api_json {
            req = req.set("X-GitHub-Api-Version", "2022-11-28");
        }
        if !token.is_empty() && url_host(&current_url).eq_ignore_ascii_case("api.github.com") {
            req = req.set("Authorization", &format!("Bearer {token}"));
        }
        match req.call() {
            Ok(r) if matches!(r.status(), 301 | 302 | 303 | 307 | 308) => {
                hops += 1;
                if hops > 8 {
                    return Err("Too many redirects.".into());
                }
                let loc = r
                    .header("Location")
                    .ok_or_else(|| "Redirect missing Location header.".to_string())?;
                if !is_https_url(loc) {
                    return Err("Refused redirect to non-HTTPS URL.".into());
                }
                current_url = loc.to_string();
            }
            Ok(r) => break r,
            Err(ureq::Error::Status(code, r)) => {
                return Err(format!("HTTP {code} {}", r.status_text()));
            }
            Err(e) => return Err(e.to_string()),
        }
    };

    let total = resp
        .header("Content-Length")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let mut reader = resp.into_reader();
    let mut buf = [0u8; 65536];
    loop {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Err("Download cancelled.".into());
        }
        let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        on_chunk(&buf[..n], total);
    }
    Ok(())
}

pub fn github_get_bytes(
    url: &str,
    user_agent: &str,
    api_json: bool,
    timeout_secs: u64,
    token: &str,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    github_get(url, user_agent, api_json, timeout_secs, token, cancel, |chunk, _| {
        out.extend_from_slice(chunk);
    })?;
    Ok(out)
}

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<(PathBuf, PathBuf)>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Release archive contains an unexpected symlink.",
            ));
        }
        if meta.is_dir() {
            collect_files(root, &path, out)?;
        } else if meta.is_file() {
            let rel = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
            out.push((path, rel));
        }
    }
    Ok(())
}

pub fn install_tree_safe(src_dir: &Path, dest_dir: &Path, platform: &str) -> io::Result<()> {
    let mut files = Vec::new();
    collect_files(src_dir, src_dir, &mut files)?;

    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut created: Vec<PathBuf> = Vec::new();

    let res: io::Result<()> = (|| {
        for (src, rel) in &files {
            // Defense-in-depth: reject absolute or parent components
            if rel
                .components()
                .any(|c| !matches!(c, Component::Normal(_)))
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Release archive contains an unsafe path.",
                ));
            }
            let dest = dest_dir.join(rel);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)?;
            }
            if platform == "windows" {
                let ext = dest
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_ascii_lowercase())
                    .unwrap_or_default();
                if (ext == "exe" || ext == "dll") && dest.exists() {
                    let mut old = dest.as_os_str().to_os_string();
                    old.push(".old");
                    let old = PathBuf::from(old);
                    let _ = fs::remove_file(&old);
                    fs::rename(&dest, &old)?;
                    moved.push((dest.clone(), old));
                }
                fs::copy(src, &dest)?;
                if !moved.iter().any(|(d, _)| d == &dest) {
                    created.push(dest);
                }
            } else {
                let mut tmp = dest.as_os_str().to_os_string();
                tmp.push(".update.tmp");
                let tmp = PathBuf::from(tmp);
                fs::copy(src, &tmp)?;
                if let Ok(meta) = fs::metadata(src) {
                    let _ = fs::set_permissions(&tmp, meta.permissions());
                }
                if dest.exists() {
                    let mut bak = dest.as_os_str().to_os_string();
                    bak.push(".update.bak");
                    let bak = PathBuf::from(bak);
                    fs::copy(&dest, &bak)?;
                    moved.push((dest.clone(), bak));
                } else {
                    created.push(dest.clone());
                }
                fs::rename(&tmp, &dest)?;
            }
        }
        Ok(())
    })();

    if res.is_err() {
        for (dest, bak) in moved.into_iter().rev() {
            let _ = fs::rename(&bak, &dest);
        }
        for p in created {
            let _ = fs::remove_file(&p);
        }
    } else if platform != "windows" {
        for (_, bak) in moved {
            let _ = fs::remove_file(&bak);
        }
    }
    res
}
