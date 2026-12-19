#!/usr/bin/env python3
"""Build a self-contained Linux x86_64 AppImage for the native Rust NEST binary.

Usage:
    python3 scripts/build_appimage.py
    python3 scripts/build_appimage.py --version 0.1.1 --out dist/NEST-0.1.1-linux-x64.AppImage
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
import tempfile
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
CARGO_TOML = REPO / "Cargo.toml"
ICON_SVG = REPO / "packaging" / "nest.svg"
ICON_PNG = REPO / "packaging" / "nest.png"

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


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def read_version() -> str:
    src = CARGO_TOML.read_text(encoding="utf-8")
    m = re.search(r'^version\s*=\s*"([^"]+)"', src, re.M)
    return m.group(1) if m else "0.1.1"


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


def build_rust_binary(skip_build: bool = False) -> Path:
    bin_path = REPO / "target" / "release" / "nest"
    if not skip_build:
        subprocess.run(
            ["cargo", "build", "--release", "--manifest-path", str(CARGO_TOML)],
            check=True,
        )
    if not bin_path.is_file():
        raise SystemExit(f"Release binary not found at {bin_path}")
    return bin_path


def build_appimage(
    version: str,
    out_path: Path,
    tool: str,
    arch: str,
    binary: Path,
) -> Path:
    icon_png = ensure_icon_png()
    out_path.parent.mkdir(parents=True, exist_ok=True)

    with tempfile.TemporaryDirectory(prefix="nest-appimage-") as tmp:
        appdir = Path(tmp) / "NEST.AppDir"
        appdir.mkdir()

        usr_bin = appdir / "usr" / "bin"
        usr_bin.mkdir(parents=True, exist_ok=True)
        dst_bin = usr_bin / "nest"
        shutil.copy2(binary, dst_bin)
        make_executable(dst_bin)

        # Direct symlink — no shell wrapper or external tools required
        os.symlink("usr/bin/nest", appdir / "AppRun")

        desktop = appdir / "nest.desktop"
        desktop.write_text(DESKTOP_FILE, encoding="utf-8", newline="\n")
        if shutil.which("desktop-file-validate"):
            subprocess.run(["desktop-file-validate", str(desktop)], check=True)

        shutil.copy2(icon_png, appdir / "nest.png")
        os.symlink("nest.png", appdir / ".DirIcon")
        hicolor_256 = appdir / "usr" / "share" / "icons" / "hicolor" / "256x256" / "apps"
        hicolor_svg = appdir / "usr" / "share" / "icons" / "hicolor" / "scalable" / "apps"
        hicolor_256.mkdir(parents=True, exist_ok=True)
        hicolor_svg.mkdir(parents=True, exist_ok=True)
        shutil.copy2(icon_png, hicolor_256 / "nest.png")
        shutil.copy2(ICON_SVG, hicolor_svg / "nest.svg")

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
    digest = sha256_file(out_path)
    sha_file = out_path.parent / "SHA256SUMS.txt"
    sha_file.write_text(f"{digest}  {out_path.name}\n", encoding="utf-8", newline="\n")
    print(f"Built {out_path} ({out_path.stat().st_size / 1e6:.2f} MB)")
    print(f"SHA256: {digest}")
    return out_path


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description="Build the self-contained NEST Program Linux AppImage")
    parser.add_argument("--version", default=read_version(), help="release version string (default: from Cargo.toml)")
    parser.add_argument("--arch", default=platform.machine() or "x86_64", help="AppImage ARCH (default: host machine)")
    parser.add_argument("--out", default=None, help="output .AppImage path")
    parser.add_argument("--appimagetool", default=None, help="explicit path to appimagetool")
    parser.add_argument("--skip-build", action="store_true", help="reuse existing target/release/nest binary")
    args = parser.parse_args(argv)

    suffix = "x64" if args.arch == "x86_64" else args.arch
    out_path = Path(args.out) if args.out else (REPO / "dist" / f"NEST-{args.version}-linux-{suffix}.AppImage")
    tool = find_appimagetool(args.appimagetool)
    binary = build_rust_binary(skip_build=args.skip_build)
    build_appimage(args.version, out_path.resolve(), tool, args.arch, binary)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
