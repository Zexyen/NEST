#!/usr/bin/env python3
"""Build a Linux x86_64 AppImage for NEST Program.

Usage:
    python3 scripts/build_appimage.py
    python3 scripts/build_appimage.py --version 0.1.0 --out dist/NEST-0.1.0-linux-x64.AppImage
"""

from __future__ import annotations

import argparse
import hashlib
import os
import platform
import re
import shutil
import stat
import subprocess
import sys
import tempfile
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
LAUNCHER_PY = REPO / "launcher" / "nest_launcher.py"
ICON_SVG = REPO / "packaging" / "nest.svg"
ICON_PNG = REPO / "packaging" / "nest.png"

APP_RUN = """#!/bin/sh
set -eu
HERE="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"
export PYTHONDONTWRITEBYTECODE=1
unset PYTHONHOME
unset PYTHONPATH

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
    if command -v zenity >/dev/null 2>&1; then
        zenity --error --title="NEST Program" --text="NEST requires Python 3.10 or newer." 2>/dev/null || true
    elif command -v kdialog >/dev/null 2>&1; then
        kdialog --title="NEST Program" --error "NEST requires Python 3.10 or newer." 2>/dev/null || true
    fi
    exit 1
fi

exec "$PY" -B "$HERE/usr/share/nest/nest.py" "$@"
"""

DESKTOP_FILE = """[Desktop Entry]
Type=Application
Name=NEST Program
Comment=Armored Core Recompilation Launcher
Exec=nest
Icon=nest
Categories=Game;
Terminal=false
StartupWMClass=nest
"""


def read_version() -> str:
    src = LAUNCHER_PY.read_text(encoding="utf-8")
    m = re.search(r'^NEST_VERSION\s*=\s*"([^"]+)"', src, re.M)
    return m.group(1) if m else "0.1.0"


def find_appimagetool(explicit: str | None = None) -> str:
    candidates = [
        explicit,
        shutil.which("appimagetool"),
        str(Path.home() / ".local" / "bin" / "appimagetool"),
        str(Path.home() / ".local" / "bin" / "appimagetool-x86_64.AppImage"),
    ]
    for cand in candidates:
        if cand and os.path.isfile(cand) and os.access(cand, os.X_OK):
            return cand
    raise SystemExit("appimagetool not found on PATH or in ~/.local/bin/appimagetool")


def ensure_icon_png() -> Path:
    if ICON_PNG.is_file() and ICON_PNG.stat().st_mtime >= ICON_SVG.stat().st_mtime:
        return ICON_PNG
    if shutil.which("rsvg-convert"):
        subprocess.run(
            ["rsvg-convert", "-w", "256", "-h", "256", str(ICON_SVG), "-o", str(ICON_PNG)],
            check=True,
        )
        return ICON_PNG
    if shutil.which("magick"):
        subprocess.run(
            ["magick", "-background", "none", str(ICON_SVG), "-resize", "256x256", str(ICON_PNG)],
            check=True,
        )
        return ICON_PNG
    raise SystemExit("Need rsvg-convert or magick to render packaging/nest.png from packaging/nest.svg")


def make_executable(path: Path) -> None:
    mode = path.stat().st_mode
    path.chmod(mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)


def copy_launcher_tree(dst_root: Path) -> None:
    dst_root.mkdir(parents=True, exist_ok=True)
    for fname in ("nest.py", "LICENSE", "README.md"):
        src = REPO / fname
        if src.is_file():
            shutil.copy2(src, dst_root / fname)
    make_executable(dst_root / "nest.py")

    dst_launcher = dst_root / "launcher"
    dst_launcher.mkdir(parents=True, exist_ok=True)
    for fname in ("__init__.py", "catalog.json", "disc.py", "nest_launcher.py", "settings.json"):
        shutil.copy2(REPO / "launcher" / fname, dst_launcher / fname)
    make_executable(dst_launcher / "nest_launcher.py")

    shutil.copytree(
        REPO / "launcher" / "ui",
        dst_launcher / "ui",
        ignore=shutil.ignore_patterns("__pycache__", "*.pyc", ".DS_Store"),
    )


def build_appimage(version: str, out_path: Path, tool: str, arch: str) -> Path:
    icon_png = ensure_icon_png()
    out_path.parent.mkdir(parents=True, exist_ok=True)

    with tempfile.TemporaryDirectory(prefix="nest-appimage-") as tmp:
        appdir = Path(tmp) / "NEST.AppDir"
        appdir.mkdir()

        # AppRun
        apprun = appdir / "AppRun"
        apprun.write_text(APP_RUN, encoding="utf-8", newline="\n")
        make_executable(apprun)

        # Desktop entry + validation
        desktop = appdir / "nest.desktop"
        desktop.write_text(DESKTOP_FILE, encoding="utf-8", newline="\n")
        if shutil.which("desktop-file-validate"):
            subprocess.run(["desktop-file-validate", str(desktop)], check=True)

        # Icons (top-level + .DirIcon + hicolor theme)
        shutil.copy2(icon_png, appdir / "nest.png")
        os.symlink("nest.png", appdir / ".DirIcon")
        hicolor_256 = appdir / "usr" / "share" / "icons" / "hicolor" / "256x256" / "apps"
        hicolor_svg = appdir / "usr" / "share" / "icons" / "hicolor" / "scalable" / "apps"
        hicolor_256.mkdir(parents=True, exist_ok=True)
        hicolor_svg.mkdir(parents=True, exist_ok=True)
        shutil.copy2(icon_png, hicolor_256 / "nest.png")
        shutil.copy2(ICON_SVG, hicolor_svg / "nest.svg")

        # Application payload
        nest_share = appdir / "usr" / "share" / "nest"
        copy_launcher_tree(nest_share)

        # usr/bin/nest wrapper matching Exec=nest
        usr_bin = appdir / "usr" / "bin"
        usr_bin.mkdir(parents=True, exist_ok=True)
        bin_nest = usr_bin / "nest"
        bin_nest.write_text(
            '#!/bin/sh\nexec "$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)/AppRun" "$@"\n',
            encoding="utf-8",
            newline="\n",
        )
        make_executable(bin_nest)

        env = dict(os.environ)
        env["ARCH"] = arch
        env.setdefault("APPIMAGE_EXTRACT_AND_RUN", "1")
        if out_path.exists():
            out_path.unlink()

        subprocess.run(
            [tool, "--no-appstream", str(appdir), str(out_path)],
            env=env,
            check=True,
        )

    make_executable(out_path)

    # Write SHA-256 checksum alongside the AppImage
    h = hashlib.sha256()
    with out_path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            h.update(chunk)
    digest = h.hexdigest()
    sha_file = out_path.parent / "SHA256SUMS.txt"
    sha_file.write_text(f"{digest}  {out_path.name}\n", encoding="utf-8", newline="\n")
    print(f"Built {out_path} ({out_path.stat().st_size / 1e6:.2f} MB)")
    print(f"SHA256: {digest}")
    return out_path


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description="Build the NEST Program Linux AppImage")
    parser.add_argument("--version", default=read_version(), help="release version string (default: from nest_launcher.py)")
    parser.add_argument("--arch", default=platform.machine() or "x86_64", help="AppImage ARCH (default: host machine)")
    parser.add_argument("--out", default=None, help="output .AppImage path")
    parser.add_argument("--appimagetool", default=None, help="explicit path to appimagetool")
    args = parser.parse_args(argv)

    suffix = "x64" if args.arch == "x86_64" else args.arch
    out_path = Path(args.out) if args.out else (REPO / "dist" / f"NEST-{args.version}-linux-{suffix}.AppImage")
    tool = find_appimagetool(args.appimagetool)
    build_appimage(args.version, out_path.resolve(), tool, args.arch)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
