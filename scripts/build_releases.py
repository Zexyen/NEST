#!/usr/bin/env python3
"""Build all NEST Program release artifacts (Linux AppImage, Linux tar.gz, Windows zip).

Usage:
    python3 scripts/build_releases.py
    python3 scripts/build_releases.py --version 0.1.0 --out-dir dist
"""

from __future__ import annotations

import argparse
import hashlib
import io
import os
import platform
import shutil
import stat
import sys
import tarfile
import time
import zipfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent
if str(HERE) not in sys.path:
    sys.path.insert(0, str(HERE))

import build_appimage as appimage_mod  # noqa: E402

LINUX_RUN_SH = """#!/bin/sh
set -eu
HERE="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"
export PYTHONDONTWRITEBYTECODE=1

PY=""
for cand in python3 python3.14 python3.13 python3.12 python3.11 python3.10; do
    if command -v "$cand" >/dev/null 2>&1; then
        if "$cand" -c 'import sys; raise SystemExit(0 if sys.version_info >= (3, 10) else 1)' 2>/dev/null; then
            PY="$cand"
            break
        fi
    fi
done

if [ -z "$PY" ]; then
    echo "NEST requires Python 3.10 or newer on PATH." >&2
    exit 1
fi

exec "$PY" -B "$HERE/nest.py" "$@"
"""

WINDOWS_BAT = (
    "@echo off\r\n"
    "setlocal\r\n"
    "set \"PYTHONDONTWRITEBYTECODE=1\"\r\n"
    "set \"HERE=%~dp0\"\r\n"
    "where pyw >nul 2>nul\r\n"
    "if %errorlevel%==0 (\r\n"
    "  start \"\" pyw -3 -B \"%HERE%nest.py\" %*\r\n"
    "  exit /b 0\r\n"
    ")\r\n"
    "where pythonw >nul 2>nul\r\n"
    "if %errorlevel%==0 (\r\n"
    "  start \"\" pythonw -B \"%HERE%nest.py\" %*\r\n"
    "  exit /b 0\r\n"
    ")\r\n"
    "where py >nul 2>nul\r\n"
    "if %errorlevel%==0 (\r\n"
    "  py -3 -B \"%HERE%nest.py\" %*\r\n"
    "  exit /b %errorlevel%\r\n"
    ")\r\n"
    "where python >nul 2>nul\r\n"
    "if %errorlevel%==0 (\r\n"
    "  python -B \"%HERE%nest.py\" %*\r\n"
    "  exit /b %errorlevel%\r\n"
    ")\r\n"
    "echo NEST requires Python 3.10 or newer on PATH.\r\n"
    "pause\r\n"
    "exit /b 1\r\n"
)


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def iter_payload_files() -> list[tuple[Path, str, int]]:
    """Return (source_path, archive_rel_path, posix_mode) for every runtime file."""
    entries: list[tuple[Path, str, int]] = []
    for fname in ("nest.py", "LICENSE", "README.md"):
        src = REPO / fname
        if src.is_file():
            mode = 0o755 if fname == "nest.py" else 0o644
            entries.append((src, fname, mode))

    launcher_dir = REPO / "launcher"
    for fname in ("__init__.py", "catalog.json", "disc.py", "nest_launcher.py", "settings.json"):
        src = launcher_dir / fname
        mode = 0o755 if fname == "nest_launcher.py" else 0o644
        entries.append((src, f"launcher/{fname}", mode))

    ui_dir = launcher_dir / "ui"
    for root, dirs, files in os.walk(ui_dir):
        dirs[:] = sorted(d for d in dirs if d != "__pycache__")
        for fname in sorted(files):
            if fname.endswith((".pyc", ".pyo")) or fname == ".DS_Store":
                continue
            src = Path(root) / fname
            rel = src.relative_to(REPO).as_posix()
            entries.append((src, rel, 0o644))

    for fname in ("nest.svg", "nest.png"):
        src = REPO / "packaging" / fname
        if src.is_file():
            entries.append((src, f"packaging/{fname}", 0o644))

    return entries


def build_tar_gz(version: str, out_path: Path, arch_suffix: str) -> Path:
    top = f"NEST-{version}-linux-{arch_suffix}"
    entries = iter_payload_files()
    now = int(time.time())
    if out_path.exists():
        out_path.unlink()

    with tarfile.open(out_path, "w:gz", compresslevel=6) as tf:
        def add_bytes(rel: str, data: bytes, mode: int) -> None:
            info = tarfile.TarInfo(f"{top}/{rel}")
            info.size = len(data)
            info.mode = mode
            info.mtime = now
            info.uid = 0
            info.gid = 0
            info.uname = ""
            info.gname = ""
            tf.addfile(info, io.BytesIO(data))

        add_bytes("run.sh", LINUX_RUN_SH.encode("utf-8"), 0o755)
        for src, rel, mode in entries:
            add_bytes(rel, src.read_bytes(), mode)

    print(f"Built {out_path} ({out_path.stat().st_size / 1e6:.2f} MB)")
    return out_path


def build_windows_zip(version: str, out_path: Path) -> Path:
    top = f"NEST-{version}-windows-x64"
    entries = iter_payload_files()
    now = time.localtime()[:6]
    if out_path.exists():
        out_path.unlink()

    with zipfile.ZipFile(out_path, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=6) as zf:
        def add_bytes(rel: str, data: bytes, is_exec: bool = False) -> None:
            zi = zipfile.ZipInfo(f"{top}/{rel}", date_time=now)
            zi.compress_type = zipfile.ZIP_DEFLATED
            mode = 0o755 if is_exec else 0o644
            zi.external_attr = (stat.S_IFREG | mode) << 16
            zf.writestr(zi, data)

        add_bytes("NEST.bat", WINDOWS_BAT.encode("utf-8"), is_exec=True)
        for src, rel, mode in entries:
            data = src.read_bytes()
            if rel in ("README.md", "LICENSE"):
                data = data.replace(b"\r\n", b"\n").replace(b"\n", b"\r\n")
            add_bytes(rel, data, is_exec=bool(mode & stat.S_IXUSR))

    print(f"Built {out_path} ({out_path.stat().st_size / 1e6:.2f} MB)")
    return out_path


def write_checksums(paths: list[Path], out_dir: Path) -> Path:
    lines = [f"{sha256_file(p)}  {p.name}" for p in sorted(paths, key=lambda x: x.name)]
    sha_path = out_dir / "SHA256SUMS.txt"
    sha_path.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
    print(f"Wrote {sha_path}:")
    for line in lines:
        print(f"  {line}")
    return sha_path


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description="Build all NEST Program release packages")
    parser.add_argument("--version", default=appimage_mod.read_version(), help="release version string")
    parser.add_argument("--arch", default=platform.machine() or "x86_64", help="Linux AppImage ARCH")
    parser.add_argument("--out-dir", default=str(REPO / "dist"), help="output directory for release artifacts")
    parser.add_argument("--appimagetool", default=None, help="explicit path to appimagetool")
    args = parser.parse_args(argv)

    out_dir = Path(args.out_dir).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    arch_suffix = "x64" if args.arch == "x86_64" else args.arch

    appimage_path = out_dir / f"NEST-{args.version}-linux-{arch_suffix}.AppImage"
    targz_path = out_dir / f"NEST-{args.version}-linux-{arch_suffix}.tar.gz"
    winzip_path = out_dir / f"NEST-{args.version}-windows-x64.zip"

    # Ensure packaging icon exists before collecting tar/zip payloads
    appimage_mod.ensure_icon_png()

    tool = appimage_mod.find_appimagetool(args.appimagetool)
    appimage_mod.build_appimage(args.version, appimage_path, tool, args.arch)
    build_tar_gz(args.version, targz_path, arch_suffix)
    build_windows_zip(args.version, winzip_path)
    write_checksums([appimage_path, targz_path, winzip_path], out_dir)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
