#!/usr/bin/env python3
"""NEST Program: Unified Armored Core Recompilation Launcher (Affogato-based).

    python3 nest.py [--data-dir PATH] [--port 0] [--no-window] [--no-update-check]

A small Python standard-library HTTP server on 127.0.0.1 serving the Nest
Program Collection UI and a token-protected JSON API. Manages downloading and
updating individual recomp releases (Phobos, Deimos, and future titles),
verifying user disc dumps, syncing unified settings across every game's
pc_settings.ini, and launching games directly without their standalone windows.
"""

from __future__ import annotations

import argparse
import hashlib
import hmac
import http.server
import json
import mimetypes
import os
import re
import secrets
import shutil
import signal
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
import traceback
import urllib.error
import urllib.parse
import urllib.request
import webbrowser
import zipfile

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(HERE)
if HERE not in sys.path:
    sys.path.insert(0, HERE)

import disc as disc_mod  # noqa: E402

NEST_VERSION = "0.1.0"
PLATFORM = "windows" if sys.platform == "win32" else "linux" if sys.platform.startswith("linux") else "darwin" if sys.platform == "darwin" else "other"
HEADER = "# The PC port's settings (PC SETTINGS in the main menu).\n"
MAX_BODY = 128 * 1024
TEXTURE_CAP = 100000
FONTS = [
    "orbitron-700.woff2",
    "orbitron-900.woff2",
    "rajdhani-500.woff2",
    "rajdhani-600.woff2",
    "rajdhani-700.woff2",
]
COVER_EXTS = (".png", ".jpg", ".jpeg", ".webp")
COVER_MIME = {
    ".png": "image/png",
    ".jpg": "image/jpeg",
    ".jpeg": "image/jpeg",
    ".webp": "image/webp",
}
MUSIC_EXTS = (".ogg", ".opus", ".mp3", ".m4a", ".wav", ".flac")
MUSIC_MIME = {
    ".ogg": "audio/ogg",
    ".opus": "audio/ogg",
    ".mp3": "audio/mpeg",
    ".m4a": "audio/mp4",
    ".wav": "audio/wav",
    ".flac": "audio/flac",
}
_STAGE_RANK = {"dev": 0, "alpha": 1, "a": 1, "beta": 2, "b": 2, "rc": 3}

# On Windows the ps2-port-engine opens disc= with narrow ANSI calls; everything else is UTF-8.
DISC_CODEC = "mbcs" if PLATFORM == "windows" else "utf-8"


class ApiError(Exception):
    def __init__(self, status: int, message: str):
        super().__init__(message)
        self.status = status
        self.message = message


# ------------------------------------------------------------------ paths & data dir

def default_data_dir() -> str:
    env = os.environ.get("NEST_DATA_DIR", "").strip()
    if env:
        return os.path.abspath(os.path.expanduser(env))
    if PLATFORM == "windows":
        base = os.environ.get("LOCALAPPDATA") or os.path.expanduser("~")
        return os.path.join(base, "NEST")
    if PLATFORM == "darwin":
        return os.path.join(os.path.expanduser("~"), "Library", "Application Support", "NEST")
    xdg = os.environ.get("XDG_DATA_HOME") or os.path.join(os.path.expanduser("~"), ".local", "share")
    return os.path.join(xdg, "nest-launcher")


# ------------------------------------------------------------------ GitHub releases & safe installer

def _strip_v(version: str) -> str:
    text = (version or "").strip()
    return text[1:] if text[:1] in ("v", "V") else text


def _split_prerelease(pre: str) -> list:
    parts = []
    for token in re.findall(r"[0-9]+|[A-Za-z]+", pre):
        if token.isdigit():
            parts.append((True, int(token), ""))
        else:
            parts.append((False, 0, token.lower()))
    return parts


def compare_versions(a: str, b: str) -> int:
    """SemVer + pre-release comparison (-1, 0, +1). Stable beats pre-release of the same core."""
    def parse(raw: str):
        text = _strip_v(raw).split("+", 1)[0]
        core, _, pre = text.partition("-")
        nums = [int(p) for p in re.findall(r"[0-9]+", core)]
        return nums, pre

    na, pa = parse(a)
    nb, pb = parse(b)
    for i in range(max(len(na), len(nb))):
        x = na[i] if i < len(na) else 0
        y = nb[i] if i < len(nb) else 0
        if x != y:
            return -1 if x < y else 1
    if not pa and not pb:
        return 0
    if not pa:
        return 1
    if not pb:
        return -1
    ta, tb = _split_prerelease(pa), _split_prerelease(pb)
    for (num_a, val_a, str_a), (num_b, val_b, str_b) in zip(ta, tb):
        if num_a and num_b:
            if val_a != val_b:
                return -1 if val_a < val_b else 1
        elif num_a != num_b:
            return -1 if num_a else 1
        else:
            ra, rb = _STAGE_RANK.get(str_a, 4), _STAGE_RANK.get(str_b, 4)
            if ra != rb:
                return -1 if ra < rb else 1
            if str_a != str_b:
                return -1 if str_a < str_b else 1
    if len(ta) != len(tb):
        return -1 if len(ta) < len(tb) else 1
    return 0


def preferred_asset_names(release_name: str, version: str, platform: str = PLATFORM) -> list[str]:
    """Ordered candidate release asset filenames for the current platform."""
    base = f"{release_name}-{_strip_v(version)}"
    if platform == "windows":
        return [base + "-windows-x64.zip"]
    if platform == "linux":
        return [base + "-linux-x64.tar.gz", base + "-linux-x64.AppImage"]
    return []


def package_label(platform: str = PLATFORM) -> str:
    if platform == "windows":
        return "Windows x64 (.zip)"
    if platform == "linux":
        return "Linux x64 (.tar.gz / .AppImage)"
    return "Unsupported platform"


def parse_sha256sums(text: str, filename: str) -> str:
    for raw in (text or "").splitlines():
        line = raw.strip()
        if len(line) < 66:
            continue
        digest = line[:64].lower()
        if not re.fullmatch(r"[0-9a-f]{64}", digest) or line[64] not in (" ", "\t"):
            continue
        name = line[65:].strip().lstrip("*")
        if name.startswith("./"):
            name = name[2:]
        if name == filename:
            return digest
    return ""


def extract_release_notes(notes: str, max_lines: int = 8) -> list[str]:
    out = []
    for raw in (notes or "").splitlines():
        line = raw.strip()
        if not line:
            continue
        line = line.lstrip("#").strip()
        if not line:
            continue
        if line.startswith(("- ", "* ")):
            line = "\u2022 " + line[2:].strip()
        out.append(line)
        if len(out) >= max_lines:
            break
    return out


def is_safe_archive_member(name: str) -> bool:
    entry = (name or "").strip()
    if not entry:
        return True
    if entry.startswith(("/", "\\")) or (len(entry) >= 2 and entry[1] == ":"):
        return False
    return ".." not in re.split(r"[/\\]", entry)


def select_release(releases: list, current_version: str, release_name: str,
                   platform: str = PLATFORM) -> dict:
    """Pick the newest non-draft GitHub release and match this platform's package asset."""
    cur = _strip_v(current_version)
    best_any = None
    best_with_asset = None
    for rel in releases:
        if not isinstance(rel, dict) or rel.get("draft"):
            continue
        tag = rel.get("tag_name")
        if not isinstance(tag, str) or not _strip_v(tag):
            continue
        ver = _strip_v(tag)
        wants = preferred_asset_names(release_name, ver, platform)
        info = {
            "tag": tag,
            "version": ver,
            "title": rel.get("name") or tag,
            "page_url": rel.get("html_url") or "",
            "published_at": rel.get("published_at") or "",
            "notes": extract_release_notes(rel.get("body") or ""),
            "prerelease": bool(rel.get("prerelease")),
            "asset_name": None,
            "download_url": None,
            "asset_api_url": None,
            "size": 0,
            "sha256": "",
            "checksums_url": None,
            "checksums_api": None,
        }
        assets_by_name = {}
        for asset in rel.get("assets") or []:
            if not isinstance(asset, dict):
                continue
            aname = asset.get("name")
            dl = asset.get("browser_download_url")
            if not isinstance(aname, str) or not isinstance(dl, str):
                continue
            if aname == "SHA256SUMS.txt":
                info["checksums_url"] = dl
                info["checksums_api"] = asset.get("url")
            assets_by_name[aname] = asset

        chosen_asset = None
        for want in wants:
            if want in assets_by_name:
                chosen_asset = assets_by_name[want]
                break
        if chosen_asset is not None:
            info["asset_name"] = chosen_asset["name"]
            info["download_url"] = chosen_asset["browser_download_url"]
            info["asset_api_url"] = chosen_asset.get("url")
            info["size"] = int(chosen_asset.get("size") or 0)
            digest = chosen_asset.get("digest") or ""
            if isinstance(digest, str) and digest.startswith("sha256:"):
                info["sha256"] = digest[7:].lower()

        if best_any is None or compare_versions(info["version"], best_any["version"]) > 0:
            best_any = info
        if info["download_url"] and (best_with_asset is None or
                                     compare_versions(info["version"], best_with_asset["version"]) > 0):
            best_with_asset = info

    chosen = best_with_asset if (best_with_asset and (best_any is None or
                                 compare_versions(best_with_asset["version"], best_any["version"]) >= 0)) else best_any
    update_available = bool(chosen and (not cur or compare_versions(chosen["version"], cur) > 0))
    return {
        "current_version": cur,
        "release": chosen,
        "update_available": update_available,
    }


def _is_https_url(url: str) -> bool:
    if not isinstance(url, str) or any(c in url for c in "\r\n\0"):
        return False
    parsed = urllib.parse.urlparse(url)
    return parsed.scheme == "https" and bool(parsed.netloc)


class _SafeHttpsRedirectHandler(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        if not _is_https_url(newurl):
            raise urllib.error.URLError("Refused redirect to non-HTTPS URL.")
        new_req = super().redirect_request(req, fp, code, msg, headers, newurl)
        if new_req is not None and urllib.parse.urlparse(newurl).hostname != "api.github.com":
            new_req.remove_header("Authorization")
            new_req.unredirected_hdrs.pop("Authorization", None)
        return new_req


def _github_get(url: str, user_agent: str, api_json: bool = False, timeout: float = 10.0,
                token: str = "", cancel: threading.Event | None = None, on_chunk=None) -> bytes:
    if not _is_https_url(url):
        raise ValueError("Refused non-HTTPS URL.")
    headers = {
        "User-Agent": user_agent,
        "Accept": "application/vnd.github+json" if api_json else "application/octet-stream",
    }
    if api_json:
        headers["X-GitHub-Api-Version"] = "2022-11-28"
    if token and urllib.parse.urlparse(url).hostname == "api.github.com":
        headers["Authorization"] = "Bearer " + token
    req = urllib.request.Request(url, headers=headers)
    opener = urllib.request.build_opener(_SafeHttpsRedirectHandler())
    with opener.open(req, timeout=timeout) as resp:
        raw_len = resp.headers.get("Content-Length")
        total = int(raw_len) if raw_len and raw_len.isdigit() else 0
        chunks = []
        while True:
            if cancel is not None and cancel.is_set():
                raise RuntimeError("Download cancelled.")
            block = resp.read(65536)
            if not block:
                break
            if on_chunk is not None:
                on_chunk(block, total)
            else:
                chunks.append(block)
        return b"".join(chunks)


def _install_tree_safe(src_dir: str, dest_dir: str, platform: str = PLATFORM) -> None:
    """Copy unpacked release files into dest_dir safely, with rollback on failure."""
    moved = []
    created = []
    try:
        for root, _, names in os.walk(src_dir):
            for name in names:
                src = os.path.join(root, name)
                if os.path.islink(src):
                    raise OSError("Release archive contains an unexpected symlink.")
                rel = os.path.relpath(src, src_dir)
                dest = os.path.join(dest_dir, rel)
                os.makedirs(os.path.dirname(dest), exist_ok=True)
                if platform == "windows":
                    if os.path.splitext(dest)[1].lower() in (".exe", ".dll") and os.path.exists(dest):
                        old = dest + ".old"
                        try:
                            os.unlink(old)
                        except FileNotFoundError:
                            pass
                        os.replace(dest, old)
                        moved.append((dest, old))
                    shutil.copy2(src, dest)
                    if not any(d == dest for d, _ in moved):
                        created.append(dest)
                else:
                    tmp = dest + ".update.tmp"
                    shutil.copy2(src, tmp)
                    if os.path.exists(dest):
                        bak = dest + ".update.bak"
                        shutil.copy2(dest, bak)
                        moved.append((dest, bak))
                    else:
                        created.append(dest)
                    os.replace(tmp, dest)
    except Exception:
        for dest, bak in reversed(moved):
            try:
                os.replace(bak, dest)
            except OSError:
                pass
        for path in created:
            try:
                os.unlink(path)
            except OSError:
                pass
        raise
    else:
        if platform != "windows":
            for _, bak in moved:
                try:
                    os.unlink(bak)
                except OSError:
                    pass


# ------------------------------------------------------------------ pc_settings.ini (Affogato compatible)

def _trim(text: str) -> str:
    return text.strip(" \t\r\n")


def parse_ini(data: bytes) -> dict[str, str]:
    """Read pc_settings.ini identically to ps2-port-engine's LoadSettings."""
    values = {}
    for n, line in enumerate(data.decode("utf-8", "surrogateescape").split("\n")):
        if n == 0 and line.startswith("\ufeff"):
            line = line[1:]
        if not line or line[0] == "#" or "=" not in line:
            continue
        key, _, value = line.partition("=")
        if _trim(key):
            values[_trim(key)] = _trim(value)
    if "disc" in values and DISC_CODEC != "utf-8":
        values["disc"] = values["disc"].encode("utf-8", "surrogateescape").decode(DISC_CODEC, "replace")
    return values


def format_ini(values: dict[str, str], platform: str = PLATFORM) -> bytes:
    """Format pc_settings.ini identically to ps2-port-engine (sorted keys, CRLF on Windows)."""
    newline = b"\r\n" if platform == "windows" else b"\n"
    lines = [HEADER.rstrip("\n").encode()]
    for key in sorted(values, key=lambda k: k.encode("utf-8", "surrogateescape")):
        val = values[key]
        encoded = val.encode(DISC_CODEC, "replace") if key == "disc" and DISC_CODEC != "utf-8" \
            else val.encode("utf-8", "surrogateescape")
        lines.append(key.encode("utf-8", "surrogateescape") + b"=" + encoded)
    return newline.join(lines) + newline


def read_settings(path: str) -> dict[str, str]:
    try:
        with open(path, "rb") as handle:
            return parse_ini(handle.read())
    except FileNotFoundError:
        return {}


def write_settings(path: str, values: dict[str, str]) -> None:
    folder = os.path.dirname(path)
    os.makedirs(folder, exist_ok=True)
    fd, temp = tempfile.mkstemp(prefix=".pc_settings.", dir=folder)
    try:
        with os.fdopen(fd, "wb") as handle:
            handle.write(format_ini(values))
        os.replace(temp, path)
    except BaseException:
        try:
            os.unlink(temp)
        except OSError:
            pass
        raise


def catalog_rows(catalog: dict, platform: str = PLATFORM) -> dict[str, dict]:
    return {
        row["key"]: row
        for tab in catalog["tabs"]
        for row in tab["rows"]
        if platform in row.get("platforms", [platform])
    }


def validate_setting(catalog: dict, key, value) -> None:
    row = catalog_rows(catalog).get(key) if isinstance(key, str) else None
    if row is None:
        raise ApiError(400, f"There's no setting called {key!r}.")
    if value is None:
        return
    if not isinstance(value, str) or any(c in value for c in "\r\n\0"):
        raise ApiError(400, "A setting's value must be one line of text.")
    kind = row["kind"]
    if kind == "choice" and value not in row["values"]:
        raise ApiError(400, f"{row['label']} can't be {value!r}.")
    if kind == "slider":
        if not re.fullmatch(r"-?[0-9]+", value) or not row["min"] <= int(value) <= row["max"] \
                or (int(value) - row["min"]) % row["step"]:
            raise ApiError(400, f"{row['label']} must be a whole number from {row['min']} to {row['max']} in steps of {row['step']}.")
    if kind == "key" and value != "NONE" and value not in catalog["key_names"].values():
        raise ApiError(400, f"{value!r} isn't a key the game can use.")


# ------------------------------------------------------------------ OS & process helpers

def process_exe(pid: int) -> str | None:
    if PLATFORM == "linux":
        try:
            return os.readlink(f"/proc/{pid}/exe").removesuffix(" (deleted)")
        except OSError:
            return None
    if PLATFORM != "windows":
        return None
    import ctypes
    from ctypes import wintypes
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.OpenProcess.restype = wintypes.HANDLE
    kernel.OpenProcess.argtypes = (wintypes.DWORD, wintypes.BOOL, wintypes.DWORD)
    kernel.CloseHandle.argtypes = (wintypes.HANDLE,)
    handle = kernel.OpenProcess(0x1000, False, pid)
    if not handle:
        return None
    try:
        code, size = wintypes.DWORD(), wintypes.DWORD(32768)
        name = ctypes.create_unicode_buffer(size.value)
        if not kernel.GetExitCodeProcess(handle, ctypes.byref(code)) or code.value != 259:
            return None
        return name.value if kernel.QueryFullProcessImageNameW(handle, 0, name, ctypes.byref(size)) else None
    finally:
        kernel.CloseHandle(handle)


def same_file(a: str | None, b: str | None) -> bool:
    return bool(a and b) and os.path.normcase(os.path.realpath(a)) == os.path.normcase(os.path.realpath(b))


def read_pid(path: str) -> int | None:
    try:
        with open(path, encoding="ascii") as handle:
            return int(handle.read())
    except (OSError, ValueError):
        return None


def write_pid(path: str, pid: int | None) -> None:
    try:
        if pid is None:
            os.unlink(path)
        else:
            os.makedirs(os.path.dirname(path), exist_ok=True)
            with open(path, "w", encoding="ascii") as handle:
                handle.write(str(pid))
    except OSError:
        pass


def open_with_os(path: str) -> None:
    if PLATFORM == "windows":
        os.startfile(path)  # noqa: S606
    else:
        subprocess.Popen(
            ["open" if PLATFORM == "darwin" else "xdg-open", path],
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            start_new_session=True,
        )


def pick_file(title: str, kind: str = "disc") -> str | None:
    """Native OS file picker for disc images, cover art, or executables."""
    if kind == "cover":
        win_filter = "Images (*.png;*.jpg;*.jpeg;*.webp)|*.png;*.jpg;*.jpeg;*.webp|All files (*.*)|*.*"
        zen_filter = "Images | *.png *.PNG *.jpg *.JPG *.jpeg *.JPEG *.webp *.WEBP"
        kd_filter = "*.png *.jpg *.jpeg *.webp|Images"
    elif kind == "exe":
        win_filter = "Executables (*.exe)|*.exe|All files (*.*)|*.*"
        zen_filter = "Executables | * *.AppImage"
        kd_filter = "*|Executables"
    else:
        win_filter = "Disc images (*.iso;*.chd;*.bin;*.cue)|*.iso;*.chd;*.bin;*.cue|All files (*.*)|*.*"
        zen_filter = "Disc images | *.iso *.ISO *.chd *.CHD *.bin *.BIN *.cue *.CUE"
        kd_filter = "*.iso *.chd *.bin *.cue|Disc images"

    if PLATFORM == "windows":
        script = (
            "Add-Type -AssemblyName System.Windows.Forms;"
            "$o = New-Object System.Windows.Forms.Form -Property @{TopMost=$true};"
            "$d = New-Object System.Windows.Forms.OpenFileDialog;"
            f"$d.Title = '{title.replace(chr(39), chr(39) * 2)}';"
            f"$d.Filter = '{win_filter}';"
            "if ($d.ShowDialog($o) -eq 'OK') { [Console]::OutputEncoding = [Text.Encoding]::UTF8;"
            " [Console]::Out.Write($d.FileName) }"
        )
        commands = [["powershell", "-NoProfile", "-STA", "-Command", script]]
        extra = {"creationflags": subprocess.CREATE_NO_WINDOW}
    elif PLATFORM == "darwin":
        commands = [["osascript", "-e", f'POSIX path of (choose file with prompt "{title}")']]
        extra = {}
    else:
        commands = [
            ["zenity", "--file-selection", "--title=" + title, "--file-filter=" + zen_filter],
            ["kdialog", "--getopenfilename", os.path.expanduser("~"), kd_filter, "--title", title],
        ]
        extra = {}

    for cmd in commands:
        if not shutil.which(cmd[0]):
            continue
        res = subprocess.run(cmd, capture_output=True, stdin=subprocess.DEVNULL, **extra)
        path = res.stdout.decode("utf-8", "surrogateescape").strip("\r\n")
        return path if res.returncode == 0 and path else None
    return None


def pick_folder(title: str) -> str | None:
    """Native OS folder picker."""
    if PLATFORM == "windows":
        script = (
            "Add-Type -AssemblyName System.Windows.Forms;"
            "$o = New-Object System.Windows.Forms.Form -Property @{TopMost=$true};"
            "$d = New-Object System.Windows.Forms.FolderBrowserDialog;"
            f"$d.Description = '{title.replace(chr(39), chr(39) * 2)}';"
            "if ($d.ShowDialog($o) -eq 'OK') { [Console]::OutputEncoding = [Text.Encoding]::UTF8;"
            " [Console]::Out.Write($d.SelectedPath) }"
        )
        commands = [["powershell", "-NoProfile", "-STA", "-Command", script]]
        extra = {"creationflags": subprocess.CREATE_NO_WINDOW}
    elif PLATFORM == "darwin":
        commands = [["osascript", "-e", f'POSIX path of (choose folder with prompt "{title}")']]
        extra = {}
    else:
        commands = [
            ["zenity", "--file-selection", "--directory", "--title=" + title],
            ["kdialog", "--getexistingdirectory", os.path.expanduser("~"), "--title", title],
        ]
        extra = {}

    for cmd in commands:
        if not shutil.which(cmd[0]):
            continue
        res = subprocess.run(cmd, capture_output=True, stdin=subprocess.DEVNULL, **extra)
        path = res.stdout.decode("utf-8", "surrogateescape").strip("\r\n")
        return path if res.returncode == 0 and path else None
    return None


# ------------------------------------------------------------------ NEST unified launcher backend

class NestLauncher:
    """Multi-game unified launcher managing downloads, discs, unified settings, and direct launches."""

    def __init__(self, data_dir: str | None = None, ui_dir: str | None = None):
        self.data_dir = os.path.abspath(data_dir or default_data_dir())
        self.ui_dir = os.path.abspath(ui_dir or os.path.join(HERE, "ui"))
        self.config_path = os.path.join(self.data_dir, "config.json")
        self.work_dir = os.path.join(self.data_dir, "work")
        self.covers_dir = os.path.join(self.data_dir, "covers")
        self.music_dir = os.path.join(self.data_dir, "music")
        os.makedirs(self.data_dir, exist_ok=True)
        os.makedirs(self.work_dir, exist_ok=True)
        os.makedirs(self.covers_dir, exist_ok=True)
        os.makedirs(self.music_dir, exist_ok=True)

        with open(os.path.join(HERE, "catalog.json"), encoding="utf-8") as handle:
            cat = json.load(handle)
        self.eras: list[dict] = cat["eras"]
        self.titles: list[dict] = cat["titles"]
        self.titles_by_id: dict[str, dict] = {t["id"]: t for t in self.titles}

        with open(os.path.join(HERE, "settings.json"), encoding="utf-8") as handle:
            self.settings_catalog: dict = json.load(handle)

        self.lock = threading.RLock()
        self.config = self._load_config()
        self.disc_cache: dict[tuple, dict] = {}
        self.game_procs: dict[str, subprocess.Popen] = {}
        self.textures: dict[str, dict] = {}
        self.scan_status = {"busy": False, "last_found": 0, "message": ""}

        # Per-title download / release state
        self.downloads: dict[str, dict] = {}
        self.download_cancels: dict[str, threading.Event] = {}
        for title in self.titles:
            tid = title["id"]
            self.download_cancels[tid] = threading.Event()
            self.downloads[tid] = {
                "status": "idle",
                "busy": False,
                "latest": None,
                "downloaded": 0,
                "total": 0,
                "message": "Ready to check GitHub." if title.get("release") else "",
                "error": None,
            }

    # -- config persistence

    def _load_config(self) -> dict:
        default = {
            "disc_folder": "",
            "favorites": [],
            "unified_settings": {},
            "games": {},
        }
        try:
            with open(self.config_path, encoding="utf-8") as handle:
                loaded = json.load(handle)
            if isinstance(loaded, dict):
                default.update(loaded)
        except (OSError, ValueError):
            pass
        default.setdefault("favorites", [])
        default.setdefault("unified_settings", {})
        default.setdefault("games", {})
        return default

    def _save_config(self) -> None:
        os.makedirs(self.data_dir, exist_ok=True)
        fd, tmp = tempfile.mkstemp(prefix=".config.", dir=self.data_dir)
        try:
            with os.fdopen(fd, "w", encoding="utf-8") as handle:
                json.dump(self.config, handle, indent=2)
            os.replace(tmp, self.config_path)
        except BaseException:
            try:
                os.unlink(tmp)
            except OSError:
                pass
            raise

    def _game_cfg(self, game_id: str) -> dict:
        games = self.config.setdefault("games", {})
        entry = games.setdefault(game_id, {})
        entry.setdefault("use_unified_settings", True)
        entry.setdefault("play_seconds", 0)
        return entry

    def _require_title(self, game_id: str) -> dict:
        if not isinstance(game_id, str) or game_id not in self.titles_by_id:
            raise ApiError(404, f"Unknown game id {game_id!r}.")
        return self.titles_by_id[game_id]

    # -- game directories & binary lookup

    def game_root(self, game_id: str) -> str:
        return os.path.join(self.data_dir, "games", game_id)

    def game_bin_dir(self, game_id: str) -> str:
        return os.path.join(self.game_root(game_id), "bin")

    def game_data_dir(self, game_id: str) -> str:
        return os.path.join(self.game_root(game_id), "data")

    def game_settings_path(self, game_id: str) -> str:
        return os.path.join(self.game_data_dir(game_id), "pc_settings.ini")

    def game_pid_path(self, game_id: str) -> str:
        return os.path.join(self.work_dir, f"{game_id}.pid")

    def game_texture_dir(self, game_id: str, values: dict[str, str] | None = None) -> str:
        vals = values if values is not None else read_settings(self.game_settings_path(game_id))
        custom = vals.get("texture_pack_dir", "").strip()
        if custom:
            if os.path.isabs(custom):
                return custom
            exe = self.find_game_exe(game_id)
            base = os.path.dirname(exe) if exe else self.game_data_dir(game_id)
            return os.path.join(base, custom)
        return os.path.join(self.game_data_dir(game_id), "texture pack")

    def find_game_exe(self, game_id: str) -> str | None:
        title = self.titles_by_id.get(game_id)
        if not title:
            return None
        gcfg = self.config.get("games", {}).get(game_id, {})
        override = gcfg.get("exe_override")
        if override and os.path.isfile(override):
            return override
        rel = title.get("release") or {}
        bin_dir = self.game_bin_dir(game_id)
        if not os.path.isdir(bin_dir):
            return None
        candidates = list((rel.get("binaries") or {}).get(PLATFORM, []))
        target = title.get("target")
        if target:
            candidates.append(target + (".exe" if PLATFORM == "windows" else ""))
        for name in candidates:
            cand = os.path.join(bin_dir, name)
            if os.path.isfile(cand):
                return cand
        # Also detect versioned AppImages on Linux (e.g., AC2-PC-0.1.8-linux-x64.AppImage)
        if PLATFORM == "linux":
            for entry in sorted(os.listdir(bin_dir)):
                if entry.lower().endswith(".appimage"):
                    cand = os.path.join(bin_dir, entry)
                    if os.path.isfile(cand):
                        return cand
        return None

    def is_game_running(self, game_id: str) -> bool:
        proc = self.game_procs.get(game_id)
        if proc is not None and proc.poll() is None:
            return True
        pid = read_pid(self.game_pid_path(game_id))
        exe = self.find_game_exe(game_id)
        return bool(pid and exe and same_file(process_exe(pid), exe))

    # -- cover art discovery (user overrides > data_dir/covers > disc sidecar > bundled ui/covers)

    def find_cover_file(self, game_id: str) -> str | None:
        gcfg = self.config.get("games", {}).get(game_id, {})
        explicit = gcfg.get("cover_path")
        if explicit and os.path.isfile(explicit):
            return explicit
        # 1) <data_dir>/covers/<id>.(png|jpg|jpeg|webp)
        for ext in COVER_EXTS:
            cand = os.path.join(self.covers_dir, game_id + ext)
            if os.path.isfile(cand):
                return cand
        # 2) Sidecar next to the assigned disc image (<disc_stem>.png etc.)
        disc_path = gcfg.get("disc_path")
        if disc_path:
            stem = os.path.splitext(disc_path)[0]
            for ext in COVER_EXTS:
                cand = stem + ext
                if os.path.isfile(cand):
                    return cand
        # 3) Bundled covers in launcher/ui/covers/<id>.(png|jpg|jpeg|webp)
        bundled_dir = os.path.join(self.ui_dir, "covers")
        for ext in COVER_EXTS:
            cand = os.path.join(bundled_dir, game_id + ext)
            if os.path.isfile(cand):
                return cand
        return None

    # -- preview music discovery (user overrides > data_dir/music > bundled ui/music)

    def find_music_file(self, game_id: str) -> str | None:
        gcfg = self.config.get("games", {}).get(game_id, {})
        explicit = gcfg.get("music_path")
        if explicit and os.path.isfile(explicit):
            return explicit
        # 1) <data_dir>/music/<id>.(ogg|opus|mp3|m4a|wav|flac)
        for ext in MUSIC_EXTS:
            cand = os.path.join(self.music_dir, game_id + ext)
            if os.path.isfile(cand):
                return cand
        # 2) Bundled preview clips in launcher/ui/music/<id>.(ogg|opus|mp3|m4a|wav|flac)
        bundled_dir = os.path.join(self.ui_dir, "music")
        for ext in MUSIC_EXTS:
            cand = os.path.join(bundled_dir, game_id + ext)
            if os.path.isfile(cand):
                return cand
        return None

    # -- disc verification & folder scanning

    def game_disc(self, game_id: str) -> dict:
        title = self._require_title(game_id)
        gcfg = self.config.get("games", {}).get(game_id, {})
        path = gcfg.get("disc_path")
        if not path and title.get("release"):
            path = read_settings(self.game_settings_path(game_id)).get("disc") or None
        path = os.path.abspath(path) if path else None
        try:
            st = os.stat(path) if path else None
            key = (game_id, path, st.st_size, st.st_mtime_ns) if st else None
        except OSError:
            key = None
        if key and key in self.disc_cache:
            return dict(self.disc_cache[key])
        info = disc_mod.check_disc(
            path,
            platform=title["plat"],
            executable=title.get("executable"),
            expected_sha256=title.get("executable_sha256"),
            alt_executables=title.get("alt_executables"),
        )
        if key:
            self.disc_cache[key] = info
        return dict(info)

    def _texture_files(self, game_id: str, folder: str) -> int:
        with self.lock:
            known = self.textures.get(game_id) or {"dir": None, "files": 0, "at": 0.0, "busy": False}
            self.textures[game_id] = known
            if not known["busy"] and (known["dir"] != folder or time.time() - known["at"] > 5):
                known["busy"] = True
                threading.Thread(target=self._count_textures, args=(game_id, folder), daemon=True).start()
            return known["files"] if known["dir"] == folder else 0

    def _count_textures(self, game_id: str, folder: str) -> None:
        files = 0
        try:
            if os.path.isdir(folder):
                for _, _, names in os.walk(folder):
                    files += sum(1 for n in names if n.lower().endswith((".png", ".dds")))
                    if files >= TEXTURE_CAP:
                        break
        finally:
            with self.lock:
                self.textures[game_id] = {
                    "dir": folder, "files": min(files, TEXTURE_CAP), "at": time.time(), "busy": False,
                }

    # -- unified settings engine

    def _adapt_setting_for_game(self, title: dict, key: str, value: str | None) -> tuple[bool, str | None]:
        """Return (applicable, adapted_value) for syncing a unified setting to `title`."""
        row = catalog_rows(self.settings_catalog).get(key)
        if not row:
            return False, None
        if row.get("per_game_only"):
            return False, None
        games = row.get("games")
        if games and title["id"] not in games:
            return False, None
        if key == "update_check":
            # NEST handles updates centrally; keep standalone child update checks off.
            return True, "off"
        if key == "controller_layout" and value is not None:
            supported = title.get("supported_controller_layouts")
            if supported and value not in supported:
                return True, "classic"
        return True, value

    def _sync_game_ini(self, game_id: str) -> bool:
        """Write unified settings into a single game's pc_settings.ini. Returns False if skipped."""
        title = self._require_title(game_id)
        if not title.get("release"):
            return False
        with self.lock:
            if self.is_game_running(game_id):
                return False
            gcfg = self._game_cfg(game_id)
            if not gcfg.get("use_unified_settings", True):
                return False
            ini_path = self.game_settings_path(game_id)
            values = read_settings(ini_path)
            unified = self.config.get("unified_settings", {})
            rows = catalog_rows(self.settings_catalog)
            for key, row in rows.items():
                if row.get("per_game_only"):
                    continue
                if key in unified:
                    ok, adapted = self._adapt_setting_for_game(title, key, unified[key])
                    if ok and adapted is not None:
                        values[key] = adapted
                else:
                    # Remove synced key if unset in unified profile (reverts to game default)
                    if key != "update_check":
                        values.pop(key, None)
            values["update_check"] = "off"
            if gcfg.get("disc_path"):
                values["disc"] = gcfg["disc_path"]
            # Auto-link Deimos's ac2_save_dir to NEST's Phobos memcard if empty
            if game_id == "aa" and not values.get("ac2_save_dir"):
                phobos_mc = os.path.join(self.game_data_dir("ac2"), "memcard")
                if os.path.isdir(phobos_mc):
                    values["ac2_save_dir"] = phobos_mc
            write_settings(ini_path, values)
            return True

    def sync_all_games(self) -> dict:
        synced = []
        skipped = []
        for title in self.titles:
            if not title.get("release"):
                continue
            tid = title["id"]
            if self._sync_game_ini(tid):
                synced.append(tid)
            else:
                skipped.append(tid)
        return {"synced": synced, "skipped": skipped}

    def set_unified_setting(self, body: dict) -> dict:
        key, value = body.get("key"), body.get("value")
        validate_setting(self.settings_catalog, key, value)
        row = catalog_rows(self.settings_catalog)[key]
        if row.get("per_game_only"):
            raise ApiError(400, f"{row['label']} is configured per game rather than globally.")
        with self.lock:
            unified = self.config.setdefault("unified_settings", {})
            if value is None:
                unified.pop(key, None)
            else:
                unified[key] = _trim(value)
            self._save_config()
            result = self.sync_all_games()
        return {"unified_settings": dict(self.config["unified_settings"]), "sync": result}

    def reset_unified_tab(self, body: dict) -> dict:
        tab_id = body.get("tab")
        tab = next((t for t in self.settings_catalog["tabs"] if t["id"] == tab_id), None)
        if tab is None:
            raise ApiError(400, f"There's no settings tab called {tab_id!r}.")
        with self.lock:
            unified = self.config.setdefault("unified_settings", {})
            for row in tab["rows"]:
                if "screen" not in row and not row.get("per_game_only"):
                    unified.pop(row["key"], None)
            self._save_config()
            result = self.sync_all_games()
        return {"unified_settings": dict(self.config["unified_settings"]), "sync": result}

    def set_game_setting(self, body: dict) -> dict:
        game_id = body.get("game")
        key, value = body.get("key"), body.get("value")
        title = self._require_title(game_id)
        if not title.get("release"):
            raise ApiError(400, f"{title['name']} is not recompiled yet.")
        validate_setting(self.settings_catalog, key, value)
        row = catalog_rows(self.settings_catalog)[key]
        if key == "controller_layout" and value is not None:
            supported = title.get("supported_controller_layouts")
            if supported and value not in supported:
                raise ApiError(400, f"{title['name']} does not support controller layout {value!r}.")
        with self.lock:
            if self.is_game_running(game_id):
                raise ApiError(409, f"{title['name']} is running. Close it before changing settings.")
            gcfg = self._game_cfg(game_id)
            if not row.get("per_game_only"):
                gcfg["use_unified_settings"] = False
                self._save_config()
            ini_path = self.game_settings_path(game_id)
            values = read_settings(ini_path)
            if value is None:
                values.pop(key, None)
            else:
                values[key] = _trim(value)
            write_settings(ini_path, values)
            return {"game": game_id, "settings": self._game_settings_object(game_id)}

    def reset_game_tab(self, body: dict) -> dict:
        game_id = body.get("game")
        tab_id = body.get("tab")
        title = self._require_title(game_id)
        if not title.get("release"):
            raise ApiError(400, f"{title['name']} is not recompiled yet.")
        tab = next((t for t in self.settings_catalog["tabs"] if t["id"] == tab_id), None)
        if tab is None:
            raise ApiError(400, f"There's no settings tab called {tab_id!r}.")
        with self.lock:
            if self.is_game_running(game_id):
                raise ApiError(409, f"{title['name']} is running. Close it first.")
            ini_path = self.game_settings_path(game_id)
            values = read_settings(ini_path)
            for row in tab["rows"]:
                if "screen" not in row:
                    values.pop(row["key"], None)
            write_settings(ini_path, values)
            return {"game": game_id, "settings": self._game_settings_object(game_id)}

    def set_game_settings_mode(self, body: dict) -> dict:
        game_id = body.get("game")
        mode = body.get("mode")
        title = self._require_title(game_id)
        if mode not in ("unified", "custom"):
            raise ApiError(400, "Mode must be 'unified' or 'custom'.")
        with self.lock:
            if self.is_game_running(game_id):
                raise ApiError(409, f"{title['name']} is running. Close it first.")
            gcfg = self._game_cfg(game_id)
            gcfg["use_unified_settings"] = (mode == "unified")
            self._save_config()
            if mode == "unified":
                self._sync_game_ini(game_id)
            return {"game": game_id, "settings": self._game_settings_object(game_id)}

    def _game_settings_object(self, game_id: str) -> dict:
        gcfg = self.config.get("games", {}).get(game_id, {})
        ini_path = self.game_settings_path(game_id)
        return {
            "path": ini_path,
            "values": read_settings(ini_path),
            "locked": self.is_game_running(game_id),
            "use_unified": bool(gcfg.get("use_unified_settings", True)),
        }

    # -- GitHub release checking & downloading per game

    def auto_check_enabled(self) -> bool:
        val = self.config.get("unified_settings", {}).get("update_check", "on").lower()
        return val in ("on", "1", "true", "yes")

    def maybe_auto_check_releases(self) -> None:
        if self.auto_check_enabled():
            self.check_releases({})

    def check_releases(self, body: dict | None = None) -> dict:
        target_id = (body or {}).get("game")
        targets = [self._require_title(target_id)] if target_id else [t for t in self.titles if t.get("release")]
        started = []
        for title in targets:
            if not title.get("release"):
                continue
            tid = title["id"]
            with self.lock:
                dl = self.downloads[tid]
                if dl["busy"]:
                    continue
                dl["busy"] = True
                dl["status"] = "checking"
                dl["error"] = None
                dl["message"] = f"Checking GitHub ({title['release']['github']})..."
                started.append(tid)
            threading.Thread(target=self._run_release_check, args=(tid,), daemon=True).start()
        return {"checking": started}

    def _run_release_check(self, game_id: str) -> None:
        title = self.titles_by_id[game_id]
        rel_cfg = title["release"]
        repo = rel_cfg["github"]
        url = f"https://api.github.com/repos/{repo}/releases?per_page=20"
        ua = f"NEST-Launcher/{NEST_VERSION}"
        token = os.environ.get("NEST_GITHUB_TOKEN") or os.environ.get("PS2HOST_GITHUB_TOKEN", "")
        with self.lock:
            gcfg = self._game_cfg(game_id)
            installed_ver = gcfg.get("installed_version", "") if self.find_game_exe(game_id) else ""
        try:
            raw = _github_get(url, ua, api_json=True, timeout=10.0, token=token)
            releases = json.loads(raw.decode("utf-8"))
            if not isinstance(releases, list):
                raise ValueError("GitHub returned an unexpected response.")
            picked = select_release(releases, installed_ver, rel_cfg["name"], platform=PLATFORM)
        except Exception as exc:
            with self.lock:
                dl = self.downloads[game_id]
                dl["busy"] = False
                dl["status"] = "error"
                dl["error"] = str(exc)
                dl["message"] = f"Could not check GitHub: {exc}"
            return

        with self.lock:
            dl = self.downloads[game_id]
            dl["busy"] = False
            dl["latest"] = picked["release"]
            dl["error"] = None
            has_exe = bool(self.find_game_exe(game_id))
            if picked["release"] is None:
                dl["status"] = "up_to_date" if has_exe else "idle"
                dl["message"] = "No GitHub releases published yet."
            elif not has_exe:
                dl["status"] = "available"
                ver = picked["release"]["version"]
                dl["message"] = f"v{ver} ready to download from GitHub."
            elif picked["update_available"]:
                dl["status"] = "available"
                ver = picked["release"]["version"]
                dl["message"] = f"Update v{ver} is available on GitHub."
            else:
                dl["status"] = "up_to_date"
                dl["message"] = f"Up to date (v{picked['current_version']})."

    def install_game(self, body: dict) -> dict:
        game_id = body.get("game")
        title = self._require_title(game_id)
        if not title.get("release"):
            raise ApiError(400, f"{title['name']} has no downloadable release yet.")
        with self.lock:
            dl = self.downloads[game_id]
            if dl["busy"]:
                raise ApiError(409, f"{title['name']} is already checking or downloading.")
            if self.is_game_running(game_id):
                raise ApiError(409, f"Close {title['name']} before downloading or updating it.")
            if PLATFORM not in ("windows", "linux"):
                raise ApiError(409, "Automatic download is supported on Windows and Linux x64.")
            rel = dl.get("latest")
            self.download_cancels[game_id].clear()
            dl["busy"] = True
            dl["status"] = "downloading" if rel else "checking"
            dl["downloaded"] = 0
            dl["total"] = int(rel.get("size") or 0) if rel else 0
            dl["error"] = None
            dl["message"] = f"Downloading {title['release']['app_name']} v{rel['version']}..." if rel else "Fetching latest release..."
            rel_copy = dict(rel) if rel else None
        threading.Thread(target=self._run_game_install, args=(game_id, rel_copy), daemon=True).start()
        return {"ok": True, "game": game_id}

    def _run_game_install(self, game_id: str, rel: dict | None) -> None:
        title = self.titles_by_id[game_id]
        rel_cfg = title["release"]
        ua = f"NEST-Launcher/{NEST_VERSION}"
        token = os.environ.get("NEST_GITHUB_TOKEN") or os.environ.get("PS2HOST_GITHUB_TOKEN", "")
        cancel = self.download_cancels[game_id]
        dest_dir = self.game_bin_dir(game_id)
        stage_dir = None
        try:
            if rel is None:
                url = f"https://api.github.com/repos/{rel_cfg['github']}/releases?per_page=20"
                raw = _github_get(url, ua, api_json=True, timeout=10.0, token=token, cancel=cancel)
                releases = json.loads(raw.decode("utf-8"))
                picked = select_release(releases, "", rel_cfg["name"], platform=PLATFORM)
                rel = picked["release"]
                if not rel:
                    raise RuntimeError("No GitHub release found.")
                with self.lock:
                    self.downloads[game_id]["latest"] = rel
                    self.downloads[game_id]["status"] = "downloading"
                    self.downloads[game_id]["total"] = int(rel.get("size") or 0)

            if not rel.get("download_url"):
                raise RuntimeError(f"Release v{rel['version']} has no {package_label(PLATFORM)} package.")

            os.makedirs(dest_dir, exist_ok=True)
            stage_dir = tempfile.mkdtemp(prefix=f".nest-dl-{game_id}-", dir=self.work_dir)
            asset_name = rel["asset_name"]
            download_path = os.path.join(stage_dir, asset_name)
            dl_url = rel["asset_api_url"] if (token and rel.get("asset_api_url")) else rel["download_url"]

            hasher = hashlib.sha256()
            got = 0

            with open(download_path, "wb") as handle:
                def on_chunk(chunk: bytes, content_len: int):
                    nonlocal got
                    handle.write(chunk)
                    hasher.update(chunk)
                    got += len(chunk)
                    with self.lock:
                        dl = self.downloads[game_id]
                        dl["downloaded"] = got
                        if content_len > 0:
                            dl["total"] = content_len
                        total = dl["total"]
                        if total > 0:
                            dl["message"] = f"Downloading v{rel['version']}... {got / 1e6:.1f} / {total / 1e6:.1f} MB"
                        else:
                            dl["message"] = f"Downloading v{rel['version']}... {got / 1e6:.1f} MB"

                _github_get(dl_url, ua, api_json=False, timeout=45.0, token=token, cancel=cancel, on_chunk=on_chunk)

            if rel.get("size") and got != rel["size"]:
                raise RuntimeError(f"Downloaded size mismatch ({got} of {rel['size']} bytes).")

            with self.lock:
                dl = self.downloads[game_id]
                dl["status"] = "verifying"
                dl["message"] = "Verifying SHA-256 checksum..."

            actual_sha = hasher.hexdigest().lower()
            expected_sha = rel.get("sha256") or ""
            if not expected_sha and rel.get("checksums_url"):
                sums_url = rel["checksums_api"] if (token and rel.get("checksums_api")) else rel["checksums_url"]
                try:
                    sums_raw = _github_get(sums_url, ua, api_json=False, timeout=10.0, token=token, cancel=cancel)
                    expected_sha = parse_sha256sums(sums_raw.decode("utf-8", "replace"), asset_name)
                except Exception:
                    expected_sha = ""
            if expected_sha and actual_sha != expected_sha:
                raise RuntimeError("SHA-256 checksum mismatch. The download may be corrupted.")

            if asset_name.lower().endswith(".appimage"):
                with self.lock:
                    dl = self.downloads[game_id]
                    dl["status"] = "installing"
                    dl["message"] = "Installing AppImage..."
                os.chmod(download_path, 0o755)
                target_path = os.path.join(dest_dir, f"{rel_cfg['name']}-linux-x64.AppImage")
                shutil.copy2(download_path, target_path + ".tmp")
                os.chmod(target_path + ".tmp", 0o755)
                os.replace(target_path + ".tmp", target_path)
            else:
                with self.lock:
                    dl = self.downloads[game_id]
                    dl["status"] = "unpacking"
                    dl["message"] = f"Unpacking v{rel['version']}..."
                unpacked = os.path.join(stage_dir, "unpacked")
                os.makedirs(unpacked, exist_ok=True)
                if asset_name.lower().endswith(".zip"):
                    with zipfile.ZipFile(download_path, "r") as zf:
                        for info in zf.infolist():
                            if not is_safe_archive_member(info.filename):
                                raise RuntimeError("Archive contains an unsafe path.")
                        zf.extractall(unpacked)
                else:
                    with tarfile.open(download_path, "r:gz") as tf:
                        for member in tf.getmembers():
                            if not is_safe_archive_member(member.name) or member.issym() or member.islnk():
                                raise RuntimeError("Archive contains an unsafe path or link.")
                        tf.extractall(unpacked)
                entries = os.listdir(unpacked)
                top = (os.path.join(unpacked, entries[0])
                       if len(entries) == 1 and os.path.isdir(os.path.join(unpacked, entries[0]))
                       else unpacked)
                expected_bins = (rel_cfg.get("binaries") or {}).get(PLATFORM, [])
                if expected_bins and not any(os.path.isfile(os.path.join(top, b)) for b in expected_bins):
                    raise RuntimeError(f"Downloaded archive does not contain {expected_bins[0]}.")
                with self.lock:
                    dl = self.downloads[game_id]
                    dl["status"] = "installing"
                    dl["message"] = f"Installing v{rel['version']}..."
                _install_tree_safe(top, dest_dir, platform=PLATFORM)
                if PLATFORM == "linux":
                    for b in expected_bins:
                        p = os.path.join(dest_dir, b)
                        if os.path.isfile(p):
                            os.chmod(p, 0o755)

            with self.lock:
                gcfg = self._game_cfg(game_id)
                gcfg["installed_version"] = rel["version"]
                gcfg["installed_tag"] = rel["tag"]
                gcfg["installed_asset"] = asset_name
                gcfg["installed_at"] = time.time()
                gcfg.pop("exe_override", None)
                self._save_config()
                self._sync_game_ini(game_id)
                dl = self.downloads[game_id]
                dl["busy"] = False
                dl["status"] = "up_to_date"
                dl["error"] = None
                dl["message"] = f"Installed v{rel['version']}. Ready for sortie."
        except Exception as exc:
            cancelled = cancel.is_set()
            with self.lock:
                dl = self.downloads[game_id]
                dl["busy"] = False
                dl["status"] = "available" if cancelled else "error"
                dl["error"] = None if cancelled else str(exc)
                dl["message"] = "Download cancelled." if cancelled else f"Install failed: {exc}"
        finally:
            if stage_dir:
                shutil.rmtree(stage_dir, ignore_errors=True)

    def cancel_install(self, body: dict) -> dict:
        game_id = body.get("game")
        self._require_title(game_id)
        self.download_cancels[game_id].set()
        return {"ok": True}

    def open_release_page(self, body: dict) -> dict:
        game_id = body.get("game")
        title = self._require_title(game_id)
        rel_cfg = title.get("release") or {}
        dl = self.downloads[game_id]
        latest = dl.get("latest") or {}
        url = latest.get("page_url") or (f"https://github.com/{rel_cfg['github']}/releases" if rel_cfg.get("github") else "")
        if not _is_https_url(url):
            raise ApiError(400, "No GitHub releases page is configured for this title.")
        webbrowser.open(url)
        return {"ok": True, "url": url}

    # -- disc setup, disc folder auto-scan, covers, executables, favorites

    def set_disc(self, body: dict) -> dict:
        game_id = body.get("game")
        path = body.get("path")
        title = self._require_title(game_id)
        if not isinstance(path, str) or not path.strip():
            raise ApiError(400, "Give the path of a disc image.")
        path = os.path.abspath(os.path.expanduser(path.strip()))
        if any(c in path for c in "\r\n\0"):
            raise ApiError(400, "A path must be one line of text.")
        if DISC_CODEC != "utf-8" and path.encode(DISC_CODEC, "replace").decode(DISC_CODEC) != path:
            raise ApiError(400, "This disc path has characters outside this PC's ANSI code page. Move it to a plain folder like C:\\Games.")
        with self.lock:
            if self.is_game_running(game_id):
                raise ApiError(409, f"Close {title['name']} before changing its disc.")
            gcfg = self._game_cfg(game_id)
            gcfg["disc_path"] = path
            self.disc_cache = {k: v for k, v in self.disc_cache.items() if k[0] != game_id}
        info = self.game_disc(game_id)
        with self.lock:
            self._save_config()
            if info["status"] == "verified" and title.get("release"):
                ini_path = self.game_settings_path(game_id)
                values = read_settings(ini_path)
                values["disc"] = path
                write_settings(ini_path, values)
        return {"game": game_id, "disc": info}

    def browse_disc(self, body: dict) -> dict:
        game_id = body.get("game")
        title = self._require_title(game_id)
        return {"path": pick_file(f"Choose your {title['name']} disc image", kind="disc")}

    def set_disc_folder(self, body: dict) -> dict:
        path = body.get("path")
        if not isinstance(path, str):
            raise ApiError(400, "Provide a folder path.")
        path = os.path.abspath(os.path.expanduser(path.strip())) if path.strip() else ""
        if path and not os.path.isdir(path):
            raise ApiError(400, "That folder does not exist.")
        with self.lock:
            self.config["disc_folder"] = path
            self._save_config()
        result = self.scan_disc_folder({}) if path else {"matched": [], "scanned": 0}
        return {"disc_folder": path, "scan": result}

    def browse_disc_folder(self, body: dict | None = None) -> dict:
        return {"path": pick_folder("Choose your Armored Core disc folder")}

    def scan_disc_folder(self, body: dict | None = None) -> dict:
        folder = (body or {}).get("path") or self.config.get("disc_folder", "")
        if not folder or not os.path.isdir(folder):
            raise ApiError(400, "Set a valid Disc Folder first.")
        # Build lookup table of normalized executable / serial -> title
        id_map: dict[str, dict] = {}
        for title in self.titles:
            for cand in ([title.get("executable"), title.get("serial")] + list(title.get("alt_executables") or [])):
                if cand:
                    id_map[disc_mod.normalize_disc_id(cand)] = title

        candidates = []
        base_depth = folder.rstrip(os.sep).count(os.sep)
        for root, dirs, files in os.walk(folder):
            depth = root.rstrip(os.sep).count(os.sep) - base_depth
            if depth >= 2:
                dirs[:] = []
            # Prefer .cue over raw .bin in the same directory
            cue_bins = set()
            for f in files:
                if f.lower().endswith(".cue"):
                    try:
                        cue_bins.add(os.path.abspath(disc_mod.cue_data_file(os.path.join(root, f))))
                    except Exception:
                        pass
            for f in sorted(files):
                ext = os.path.splitext(f)[1].lower()
                if ext not in disc_mod.DISC_EXTENSIONS:
                    continue
                full = os.path.abspath(os.path.join(root, f))
                if ext == ".bin" and full in cue_bins:
                    continue
                candidates.append(full)

        matched_by_id: dict[str, dict] = {}
        for path in candidates:
            try:
                inspected = disc_mod.inspect_disc(path)
            except Exception:
                continue
            boot = inspected.get("boot")
            if not boot:
                continue
            title = id_map.get(disc_mod.normalize_disc_id(boot))
            if not title:
                continue
            tid = title["id"]
            if self.is_game_running(tid):
                continue
            checked = disc_mod.check_disc(
                path,
                platform=title["plat"],
                executable=title.get("executable"),
                expected_sha256=title.get("executable_sha256"),
                alt_executables=title.get("alt_executables"),
            )
            if checked["status"] == "verified":
                with self.lock:
                    gcfg = self._game_cfg(tid)
                    gcfg["disc_path"] = path
                    self.disc_cache = {k: v for k, v in self.disc_cache.items() if k[0] != tid}
                    self._save_config()
                    if title.get("release"):
                        ini_path = self.game_settings_path(tid)
                        values = read_settings(ini_path)
                        values["disc"] = path
                        write_settings(ini_path, values)
                matched_by_id[tid] = {"game": tid, "name": title["name"], "boot": boot, "path": path}

        matched = list(matched_by_id.values())

        with self.lock:
            self.scan_status = {
                "busy": False,
                "last_found": len(matched),
                "message": f"Scanned {len(candidates)} image(s); verified {len(matched)} title(s).",
            }
        return {"scanned": len(candidates), "matched": matched, "message": self.scan_status["message"]}

    def set_cover(self, body: dict) -> dict:
        game_id = body.get("game")
        path = body.get("path")
        self._require_title(game_id)
        if not isinstance(path, str) or not path.strip():
            raise ApiError(400, "Provide an image path.")
        path = os.path.abspath(os.path.expanduser(path.strip()))
        ext = os.path.splitext(path)[1].lower()
        if ext not in COVER_EXTS or not os.path.isfile(path):
            raise ApiError(400, "Choose a valid PNG, JPG, or WEBP image file.")
        with self.lock:
            gcfg = self._game_cfg(game_id)
            gcfg["cover_path"] = path
            self._save_config()
        return {"ok": True, "game": game_id, "cover_url": f"/api/cover/{game_id}?t={int(time.time())}"}

    def reset_cover(self, body: dict) -> dict:
        game_id = body.get("game")
        self._require_title(game_id)
        with self.lock:
            gcfg = self._game_cfg(game_id)
            gcfg.pop("cover_path", None)
            self._save_config()
        return {"ok": True, "game": game_id}

    def browse_cover(self, body: dict) -> dict:
        game_id = body.get("game")
        title = self._require_title(game_id)
        return {"path": pick_file(f"Choose box art for {title['name']}", kind="cover")}

    def set_exe(self, body: dict) -> dict:
        game_id = body.get("game")
        path = body.get("path")
        title = self._require_title(game_id)
        if not title.get("release"):
            raise ApiError(400, f"{title['name']} is not recompiled yet.")
        with self.lock:
            gcfg = self._game_cfg(game_id)
            if path is None or not str(path).strip():
                gcfg.pop("exe_override", None)
            else:
                resolved = os.path.abspath(os.path.expanduser(str(path).strip()))
                if not os.path.isfile(resolved):
                    raise ApiError(400, "There is no executable at that path.")
                gcfg["exe_override"] = resolved
            self._save_config()
        return {"ok": True, "exe": self.find_game_exe(game_id)}

    def browse_exe(self, body: dict) -> dict:
        game_id = body.get("game")
        title = self._require_title(game_id)
        return {"path": pick_file(f"Locate {title['name']} executable", kind="exe")}

    def toggle_favorite(self, body: dict) -> dict:
        game_id = body.get("game")
        self._require_title(game_id)
        with self.lock:
            favs = self.config.setdefault("favorites", [])
            if game_id in favs:
                favs.remove(game_id)
                is_fav = False
            else:
                favs.append(game_id)
                is_fav = True
            self._save_config()
        return {"game": game_id, "favorite": is_fav, "favorites": list(favs)}

    # -- launching games directly

    def play_game(self, body: dict) -> dict:
        game_id = body.get("game")
        title = self._require_title(game_id)
        if not title.get("release"):
            raise ApiError(409, f"{title['name']} is not yet recompiled.")
        with self.lock:
            if self.is_game_running(game_id):
                raise ApiError(409, f"{title['name']} is already running.")
            if self.downloads[game_id]["busy"]:
                raise ApiError(409, f"{title['name']} is currently downloading or updating.")
            exe = self.find_game_exe(game_id)
            if not exe:
                raise ApiError(409, f"Download {title['release']['app_name']} first.")
            disc_info = self.game_disc(game_id)
            if disc_info["status"] != "verified":
                raise ApiError(409, "Choose a verified disc image first.")

            data_dir = self.game_data_dir(game_id)
            os.makedirs(data_dir, exist_ok=True)
            # Ensure unified settings & disc path are written right before launch
            self._sync_game_ini(game_id)
            ini_path = self.game_settings_path(game_id)
            values = read_settings(ini_path)
            if values.get("disc") != disc_info["path"] or values.get("update_check") != "off":
                values["disc"] = disc_info["path"]
                values["update_check"] = "off"
                write_settings(ini_path, values)

            if PLATFORM == "windows":
                flags = {"creationflags": subprocess.DETACHED_PROCESS | subprocess.CREATE_NEW_PROCESS_GROUP}
            else:
                flags = {"start_new_session": True}

            env = {k: v for k, v in os.environ.items() if k not in ("APPDIR", "APPIMAGE", "ARGV0", "OWD")}
            env["PS2HOST_NO_LAUNCHER"] = "1"
            env["RECOMPLAUNCHER"] = "1"
            cmd = [exe, "--no-launcher", "--game", disc_info["path"], "--data", data_dir]
            proc = subprocess.Popen(
                cmd,
                cwd=os.path.dirname(exe),
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                **flags,
            )
            self.game_procs[game_id] = proc
            write_pid(self.game_pid_path(game_id), proc.pid)
            started_at = time.time()
            threading.Thread(target=self._watch_game_proc, args=(game_id, proc, started_at), daemon=True).start()
        return {"ok": True, "game": game_id, "pid": proc.pid, "closing": True}

    def _watch_game_proc(self, game_id: str, proc: subprocess.Popen, started_at: float) -> None:
        try:
            proc.wait()
        finally:
            elapsed = max(0, int(time.time() - started_at))
            with self.lock:
                if self.game_procs.get(game_id) is proc:
                    self.game_procs.pop(game_id, None)
                write_pid(self.game_pid_path(game_id), None)
                if elapsed > 0:
                    gcfg = self._game_cfg(game_id)
                    gcfg["play_seconds"] = int(gcfg.get("play_seconds", 0)) + elapsed
                    self._save_config()

    # -- folder & cache utilities

    def open_game_path(self, body: dict) -> dict:
        game_id = body.get("game")
        what = body.get("what")
        title = self._require_title(game_id)
        data_dir = self.game_data_dir(game_id)
        if what == "data":
            path = data_dir
            os.makedirs(path, exist_ok=True)
        elif what == "saves":
            path = os.path.join(data_dir, "memcard")
            os.makedirs(path, exist_ok=True)
        elif what == "texture_pack":
            path = self.game_texture_dir(game_id)
            os.makedirs(path, exist_ok=True)
        elif what == "bin":
            path = self.game_bin_dir(game_id)
            os.makedirs(path, exist_ok=True)
        elif what == "log":
            target = title.get("target") or game_id
            path = os.path.join(data_dir, f"{target}.log")
            if not os.path.exists(path):
                raise ApiError(404, "There's no game log there yet.")
        else:
            raise ApiError(400, "Can open data, saves, texture_pack, bin, or log.")
        open_with_os(path)
        return {"ok": True, "path": path}

    def clear_shader_cache(self, body: dict) -> dict:
        game_id = body.get("game")
        title = self._require_title(game_id)
        with self.lock:
            if self.is_game_running(game_id):
                raise ApiError(409, f"Close {title['name']} before clearing its shader cache.")
            cache_dir = os.path.join(self.game_data_dir(game_id), "cache")
            if os.path.isdir(cache_dir):
                shutil.rmtree(cache_dir, ignore_errors=True)
        return {"ok": True}

    # -- full UI state snapshot

    def title_state(self, title: dict) -> dict:
        tid = title["id"]
        gcfg = self.config.get("games", {}).get(tid, {})
        disc_info = self.game_disc(tid)
        exe = self.find_game_exe(tid)
        installed = bool(exe)
        running = self.is_game_running(tid)
        has_release = bool(title.get("release"))
        settings = self._game_settings_object(tid) if has_release else None
        tex_dir = self.game_texture_dir(tid, settings["values"]) if settings else None
        tex_files = self._texture_files(tid, tex_dir) if tex_dir else 0
        cover_file = self.find_cover_file(tid)
        cover_mtime = int(os.stat(cover_file).st_mtime) if cover_file else 0
        music_file = self.find_music_file(tid)
        music_mtime = int(os.stat(music_file).st_mtime) if music_file else 0

        with self.lock:
            dl = dict(self.downloads[tid])
        latest = dl.get("latest")
        installed_ver = gcfg.get("installed_version", "") if installed else ""
        update_available = bool(
            installed and latest and latest.get("version") and
            (not installed_ver or compare_versions(latest["version"], installed_ver) > 0)
        )

        ready = bool(has_release and installed and disc_info["status"] == "verified" and not dl["busy"] and not running)
        return {
            **title,
            "favorite": tid in self.config.get("favorites", []),
            "installed": installed,
            "exe": exe,
            "installed_version": installed_ver,
            "exe_override": bool(gcfg.get("exe_override")),
            "running": running,
            "ready": ready,
            "play_seconds": int(gcfg.get("play_seconds", 0)),
            "disc": disc_info,
            "cover_url": f"/api/cover/{tid}?t={cover_mtime}" if cover_file else None,
            "has_custom_cover": bool(gcfg.get("cover_path") and os.path.isfile(gcfg["cover_path"])),
            "music_url": f"/api/music/{tid}?t={music_mtime}" if music_file else None,
            "settings": settings,
            "texture_pack": (
                {"dir": tex_dir, "exists": os.path.isdir(tex_dir), "files": tex_files}
                if tex_dir else None
            ),
            "download": {
                "status": dl["status"],
                "busy": dl["busy"],
                "downloaded": dl["downloaded"],
                "total": dl["total"],
                "message": dl["message"],
                "error": dl["error"],
                "update_available": update_available,
                "latest_version": latest["version"] if latest else None,
                "latest_tag": latest["tag"] if latest else None,
                "latest_notes": latest["notes"] if latest else [],
                "asset_name": latest["asset_name"] if latest else None,
                "asset_size": latest["size"] if latest else 0,
                "release_url": (latest["page_url"] if latest and latest.get("page_url")
                                else (f"https://github.com/{title['release']['github']}/releases"
                                      if has_release else "")),
                "package_label": package_label(PLATFORM),
            },
        }

    def state(self) -> dict:
        titles_out = [self.title_state(t) for t in self.titles]
        discs_verified = sum(1 for t in titles_out if t["disc"]["status"] == "verified")
        playable_count = sum(1 for t in titles_out if t["status"] == "playable")
        installed_count = sum(1 for t in titles_out if t["installed"])
        return {
            "version": NEST_VERSION,
            "platform": PLATFORM,
            "data_dir": self.data_dir,
            "disc_folder": self.config.get("disc_folder", ""),
            "scan": dict(self.scan_status),
            "eras": self.eras,
            "titles": titles_out,
            "catalog": self.settings_catalog,
            "unified_settings": dict(self.config.get("unified_settings", {})),
            "summary": {
                "total_titles": len(titles_out),
                "playable": playable_count,
                "installed": installed_count,
                "discs_verified": discs_verified,
            },
        }


# ------------------------------------------------------------------ HTTP server

ROUTES = {
    ("GET", "/api/state"): lambda launcher, body: launcher.state(),
    ("POST", "/api/releases/check"): NestLauncher.check_releases,
    ("POST", "/api/game/install"): NestLauncher.install_game,
    ("POST", "/api/game/install/cancel"): NestLauncher.cancel_install,
    ("POST", "/api/game/release/open"): NestLauncher.open_release_page,
    ("POST", "/api/game/play"): NestLauncher.play_game,
    ("POST", "/api/game/disc"): NestLauncher.set_disc,
    ("POST", "/api/game/disc/browse"): NestLauncher.browse_disc,
    ("POST", "/api/game/cover"): NestLauncher.set_cover,
    ("POST", "/api/game/cover/browse"): NestLauncher.browse_cover,
    ("POST", "/api/game/cover/reset"): NestLauncher.reset_cover,
    ("POST", "/api/game/exe"): NestLauncher.set_exe,
    ("POST", "/api/game/exe/browse"): NestLauncher.browse_exe,
    ("POST", "/api/game/favorite"): NestLauncher.toggle_favorite,
    ("POST", "/api/game/open"): NestLauncher.open_game_path,
    ("POST", "/api/game/clear-cache"): NestLauncher.clear_shader_cache,
    ("POST", "/api/game/settings"): NestLauncher.set_game_setting,
    ("POST", "/api/game/settings/defaults"): NestLauncher.reset_game_tab,
    ("POST", "/api/game/settings/mode"): NestLauncher.set_game_settings_mode,
    ("POST", "/api/settings/unified"): NestLauncher.set_unified_setting,
    ("POST", "/api/settings/unified/defaults"): NestLauncher.reset_unified_tab,
    ("POST", "/api/settings/unified/sync"): lambda launcher, body: launcher.sync_all_games(),
    ("POST", "/api/disc-folder"): NestLauncher.set_disc_folder,
    ("POST", "/api/disc-folder/browse"): NestLauncher.browse_disc_folder,
    ("POST", "/api/disc-folder/scan"): NestLauncher.scan_disc_folder,
    ("POST", "/api/exit"): lambda launcher, body: {"ok": True},
}


class Handler(http.server.BaseHTTPRequestHandler):
    server_version = "NestAffogato"
    timeout = 30

    def log_message(self, format, *args):  # noqa: A002
        pass

    def do_GET(self):
        self.handle_request("GET")

    def do_POST(self):
        self.handle_request("POST")

    def send(self, status: int, data: bytes, content_type: str) -> None:
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Cache-Control", "no-store")
        self.send_header("X-Content-Type-Options", "nosniff")
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(data)

    def send_json(self, status: int, payload: dict) -> None:
        self.send(status, json.dumps(payload).encode("utf-8"), "application/json")

    def handle_request(self, method: str) -> None:
        server = self.server
        port = server.server_address[1]
        if self.headers.get("Host", "") not in (f"127.0.0.1:{port}", f"localhost:{port}"):
            return self.send_json(403, {"error": "NEST only answers on localhost."})
        path = self.path.split("?", 1)[0]

        # User-supplied cover art endpoint (unauthenticated GET on localhost like static assets)
        if method == "GET" and path.startswith("/api/cover/"):
            game_id = path[len("/api/cover/"):]
            if game_id not in server.launcher.titles_by_id:
                return self.send_json(404, {"error": "Unknown game."})
            cover_path = server.launcher.find_cover_file(game_id)
            if not cover_path:
                return self.send_json(404, {"error": "No custom cover."})
            ext = os.path.splitext(cover_path)[1].lower()
            mime = COVER_MIME.get(ext) or mimetypes.guess_type(cover_path)[0] or "application/octet-stream"
            try:
                with open(cover_path, "rb") as handle:
                    return self.send(200, handle.read(), mime)
            except OSError:
                return self.send_json(404, {"error": "Cover file unreadable."})

        # Per-title preview music endpoint (unauthenticated GET on localhost like static assets)
        if method == "GET" and path.startswith("/api/music/"):
            game_id = path[len("/api/music/"):]
            if game_id not in server.launcher.titles_by_id:
                return self.send_json(404, {"error": "Unknown game."})
            music_path = server.launcher.find_music_file(game_id)
            if not music_path:
                return self.send_json(404, {"error": "No preview track."})
            ext = os.path.splitext(music_path)[1].lower()
            mime = MUSIC_MIME.get(ext) or mimetypes.guess_type(music_path)[0] or "application/octet-stream"
            try:
                with open(music_path, "rb") as handle:
                    return self.send(200, handle.read(), mime)
            except OSError:
                return self.send_json(404, {"error": "Music file unreadable."})

        if path.startswith("/api/"):
            token = self.headers.get("X-Affogato-Token", "").encode("utf-8", "surrogateescape")
            if not hmac.compare_digest(token, server.token.encode()):
                return self.send_json(403, {"error": "Missing or wrong launcher token."})
            route = ROUTES.get((method, path))
            if route is None:
                return self.send_json(404, {"error": "There's no such API call."})
            try:
                body = self.read_body() if method == "POST" else {}
                payload = route(server.launcher, body)
                self.send_json(200, payload)
            except ApiError as exc:
                return self.send_json(exc.status, {"error": exc.message})
            except Exception:
                traceback.print_exc()
                return self.send_json(500, {"error": "The launcher hit an error. Its console says more."})
            if path == "/api/exit" or (path == "/api/game/play" and isinstance(payload, dict) and payload.get("ok")):
                server.exit.set()
                threading.Thread(target=server.shutdown, daemon=True).start()
            return None

        static = server.static.get(path) if method == "GET" else None
        if static is None:
            return self.send_json(404, {"error": "Not found."})
        file_path, content_type = static
        try:
            with open(file_path, "rb") as handle:
                data = handle.read()
        except OSError:
            return self.send_json(404, {"error": "Not found."})
        if content_type.startswith("text/html"):
            data = data.replace(b"{{TOKEN}}", server.token.encode())
        return self.send(200, data, content_type)

    def read_body(self) -> dict:
        try:
            length = int(self.headers.get("Content-Length", "0"))
        except ValueError:
            raise ApiError(400, "Bad Content-Length.")
        if length < 0 or length > MAX_BODY:
            raise ApiError(413, "The request is too large.")
        try:
            body = json.loads(self.rfile.read(length) or b"{}")
        except (ValueError, RecursionError):
            raise ApiError(400, "The request isn't valid JSON.")
        if not isinstance(body, dict):
            raise ApiError(400, "The request must be a JSON object.")
        return body


def make_server(launcher: NestLauncher, port: int = 0) -> http.server.ThreadingHTTPServer:
    server = http.server.ThreadingHTTPServer(("127.0.0.1", port), Handler)
    server.daemon_threads = True
    server.launcher = launcher
    server.token = secrets.token_urlsafe(24)
    server.exit = threading.Event()
    index = (os.path.join(launcher.ui_dir, "index.html"), "text/html; charset=utf-8")
    server.static = {
        "/": index,
        "/index.html": index,
        "/covers.js": (os.path.join(launcher.ui_dir, "covers.js"), "application/javascript; charset=utf-8"),
        "/fontsvar.js": (os.path.join(launcher.ui_dir, "fontsvar.js"), "application/javascript; charset=utf-8"),
        "/img/phobos-patch.png": (os.path.join(launcher.ui_dir, "img", "phobos-patch.png"), "image/png"),
        "/img/deimos-patch.png": (os.path.join(launcher.ui_dir, "img", "deimos-patch.png"), "image/png"),
    }
    server.static.update({
        "/fonts/" + f: (os.path.join(launcher.ui_dir, "fonts", f), "font/woff2")
        for f in FONTS
    })
    return server


def find_browser() -> str | None:
    """Locate a Chromium-family browser for an app-mode launcher window."""
    for name in (
        "chromium", "chromium-browser", "google-chrome", "google-chrome-stable",
        "brave", "brave-browser", "microsoft-edge", "microsoft-edge-stable", "msedge",
    ):
        found = shutil.which(name)
        if found:
            return found
    if PLATFORM == "windows":
        for root in filter(None, (
            os.environ.get("ProgramFiles(x86)"),
            os.environ.get("ProgramFiles"),
            os.environ.get("LOCALAPPDATA"),
        )):
            for relative in (
                r"Microsoft\Edge\Application\msedge.exe",
                r"Google\Chrome\Application\chrome.exe",
                r"BraveSoftware\Brave-Browser\Application\brave.exe",
            ):
                cand = os.path.join(root, relative)
                if os.path.exists(cand):
                    return cand
    return None


def detect_primary_display() -> tuple[int, int] | None:
    """Best-effort primary monitor (width, height) detection for aspect-aware window sizing."""
    try:
        if PLATFORM == "windows":
            import ctypes
            user32 = ctypes.windll.user32
            w = int(user32.GetSystemMetrics(0))
            h = int(user32.GetSystemMetrics(1))
            if w >= 800 and h >= 600:
                return (w, h)
        elif PLATFORM == "linux" and shutil.which("xrandr"):
            out = subprocess.check_output(
                ["xrandr", "--current"],
                stderr=subprocess.DEVNULL,
                text=True,
                timeout=1.5,
            )
            m = re.search(r"connected\s+primary\s+(\d+)x(\d+)\+", out)
            if not m:
                m = re.search(r"connected\s+(\d+)x(\d+)\+", out)
            if m:
                w, h = int(m.group(1)), int(m.group(2))
                if w >= 800 and h >= 600:
                    return (w, h)
    except Exception:
        pass
    return None


def initial_window_size(screen_size: tuple[int, int] | None = None) -> tuple[int, int]:
    """Choose a comfortable initial window size matching the display aspect ratio (16:9, 16:10, 21:9, 32:9)."""
    dims = screen_size if screen_size is not None else detect_primary_display()
    if not dims:
        return (1600, 900)
    mw, mh = dims
    if mw < 800 or mh < 600:
        return (1600, 900)
    ar = mw / mh
    # Standard 16:9 desktop displays keep the crisp 1600x900 default when it fits comfortably
    if 1.74 <= ar <= 1.82 and mw >= 1760 and mh >= 1000:
        return (1600, 900)
    # 16:10 desktop displays (1920x1200, 2560x1600) open cleanly at 1600x1000
    if 1.56 <= ar <= 1.64 and mw >= 1760 and mh >= 1100:
        return (1600, 1000)
    # Handheld / compact displays (e.g., 1280x800 Steam Deck) fill without overflowing
    if mw <= 1440 or mh <= 840:
        return (mw, mh)
    # Ultrawide (21:9, 32:9) and other displays: preserve native aspect ratio at ~82% height (capped at 900px logical base)
    h = min(900, max(720, int(round(mh * 0.82))))
    w = int(round(h * ar))
    max_w = int(round(mw * 0.88))
    if w > max_w:
        w = max_w
        h = max(600, int(round(w / ar)))
    return (w, h)


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description="NEST Program: Armored Core Recompilation Launcher")
    parser.add_argument("--data-dir", default=None, help="directory where NEST stores downloaded ports, saves, and settings")
    parser.add_argument("--port", type=int, default=0, help="localhost port to bind (0 for any free port)")
    parser.add_argument("--no-window", action="store_true", help="don't open a browser window")
    parser.add_argument("--no-update-check", action="store_true", help="skip checking GitHub releases on startup")
    parser.add_argument("--title-screen", action="store_true", help="open on the Title attract screen instead of Collection")
    parser.add_argument("--fullscreen", action="store_true", help="launch the app window in fullscreen mode")
    args = parser.parse_args(argv)

    launcher = NestLauncher(data_dir=args.data_dir)
    if not args.no_update_check:
        launcher.maybe_auto_check_releases()

    server = make_server(launcher, args.port)
    suffix = "#title" if args.title_screen else ""
    url = f"http://127.0.0.1:{server.server_address[1]}/{suffix}"
    if sys.stdout is not None:
        print(f"NEST Launcher: {url}", flush=True)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    browser = None if args.no_window else find_browser()

    def leave(signum, frame):
        raise SystemExit(128 + signum)

    for name in ("SIGTERM", "SIGHUP", "SIGBREAK"):
        if hasattr(signal, name):
            signal.signal(getattr(signal, name), leave)
    try:
        if browser:
            win_w, win_h = initial_window_size()
            cmd = [
                browser,
                "--app=" + url,
                f"--window-size={win_w},{win_h}",
                "--no-first-run",
                "--no-default-browser-check",
                "--autoplay-policy=no-user-gesture-required",
                "--user-data-dir=" + os.path.join(launcher.work_dir, "profile"),
            ]
            if args.fullscreen:
                cmd.append("--start-fullscreen")
            bproc = subprocess.Popen(cmd)
            try:
                while bproc.poll() is None:
                    if server.exit.wait(0.15):
                        try:
                            bproc.wait(timeout=0.45)
                        except subprocess.TimeoutExpired:
                            bproc.terminate()
                            try:
                                bproc.wait(timeout=2.0)
                            except subprocess.TimeoutExpired:
                                bproc.kill()
                        break
            finally:
                if bproc.poll() is None:
                    bproc.terminate()
        else:
            if not args.no_window:
                webbrowser.open(url)
            while not server.exit.wait(0.5):
                pass
    except KeyboardInterrupt:
        pass
    finally:
        server.shutdown()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
