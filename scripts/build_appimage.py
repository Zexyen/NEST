#!/usr/bin/env python3
"""Build a self-contained Linux x86_64 AppImage for NEST Program (bundled Python 3.14).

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
import sys
import tarfile
import tempfile
import urllib.request
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
LAUNCHER_PY = REPO / "launcher" / "nest_launcher.py"
ICON_SVG = REPO / "packaging" / "nest.svg"
ICON_PNG = REPO / "packaging" / "nest.png"

PBS_TAG = "20261215"
PY_VERSION = "3.14.11"
PYTHON_ASSETS = {
    "linux-x86_64": (
        f"cpython-{PY_VERSION}+{PBS_TAG}-x86_64-unknown-linux-gnu-install_only_stripped.tar.gz",
        f"https://github.com/astral-sh/python-build-standalone/releases/download/{PBS_TAG}/"
        f"cpython-{PY_VERSION}%2B{PBS_TAG}-x86_64-unknown-linux-gnu-install_only_stripped.tar.gz",
        "af8720bd1e0d71d84f3da6cbf0d8ac93fc1bc381e868f173c880a3f134bd0b19",
    ),
    "windows-x86_64": (
        f"cpython-{PY_VERSION}+{PBS_TAG}-x86_64-pc-windows-msvc-install_only_stripped.tar.gz",
        f"https://github.com/astral-sh/python-build-standalone/releases/download/{PBS_TAG}/"
        f"cpython-{PY_VERSION}%2B{PBS_TAG}-x86_64-pc-windows-msvc-install_only_stripped.tar.gz",
        "2f672c11688b2da2978d8cdad544ae6b8260e015a913f0890b57855da0d7a69d",
    ),
}

UNUSED_STDLIB_DIRS = (
    "site-packages",
    "ensurepip",
    "idlelib",
    "tkinter",
    "turtledemo",
    "pydoc_data",
    "venv",
    "unittest",
    "test",
    "sqlite3",
    "curses",
    "lib2to3",
    "__pycache__",
)

APP_RUN = """#!/bin/sh
set -eu
HERE="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"
unset PYTHONHOME
unset PYTHONPATH
export PYTHONDONTWRITEBYTECODE=1

if [ -z "${SSL_CERT_FILE:-}" ] && [ ! -r /etc/ssl/certs/ca-bundle.crt ]; then
    for ca in /etc/ssl/certs/ca-certificates.crt /etc/pki/tls/certs/ca-bundle.crt /etc/ssl/cert.pem; do
        if [ -r "$ca" ]; then
            export SSL_CERT_FILE="$ca"
            break
        fi
    done
fi

exec "$HERE/usr/share/nest/python/bin/python3.14" -s -E -B "$HERE/usr/share/nest/nest.py" "$@"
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


def build_cache_dir() -> Path:
    env = os.environ.get("NEST_BUILD_CACHE", "").strip()
    path = Path(env).expanduser() if env else (Path.home() / ".cache" / "nest-build")
    path.mkdir(parents=True, exist_ok=True)
    return path


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def fetch_python_archive(target: str) -> Path:
    filename, url, expected_sha = PYTHON_ASSETS[target]
    cache_path = build_cache_dir() / filename
    if cache_path.is_file() and sha256_file(cache_path) == expected_sha:
        return cache_path
    print(f"Downloading {filename}...")
    tmp_path = cache_path.with_suffix(cache_path.suffix + ".part")
    req = urllib.request.Request(url, headers={"User-Agent": "NEST-Release-Builder"})
    with urllib.request.urlopen(req, timeout=120) as resp, tmp_path.open("wb") as out:
        shutil.copyfileobj(resp, out)
    actual = sha256_file(tmp_path)
    if actual != expected_sha:
        tmp_path.unlink(missing_ok=True)
        raise SystemExit(f"SHA-256 mismatch for {filename}: got {actual}, expected {expected_sha}")
    tmp_path.replace(cache_path)
    return cache_path


def _strip_tree_pycache(root: Path) -> None:
    for p in list(root.rglob("__pycache__")):
        shutil.rmtree(p, ignore_errors=True)
    for p in list(root.rglob("*.pyc")) + list(root.rglob("*.pyo")):
        p.unlink(missing_ok=True)


def stage_linux_python(dst_dir: Path) -> Path:
    """Extract and trim the self-contained Linux x86_64 CPython 3.14 runtime into dst_dir."""
    archive = fetch_python_archive("linux-x86_64")
    if dst_dir.exists():
        shutil.rmtree(dst_dir)
    with tempfile.TemporaryDirectory(prefix="nest-py-linux-") as tmp:
        with tarfile.open(archive, "r:gz") as tf:
            tf.extractall(tmp, filter="tar")
        extracted = Path(tmp) / "python"
        # Trim unused components not needed by NEST
        for rel in ("include", "share", "lib/pkgconfig"):
            shutil.rmtree(extracted / rel, ignore_errors=True)
        lib_dir = extracted / "lib"
        for pattern in ("libpython*", "libtcl*", "libtk*", "libncurses*", "tcl*", "tk*", "itcl*", "thread*"):
            for p in list(lib_dir.glob(pattern)):
                if p.is_dir() and not p.is_symlink():
                    shutil.rmtree(p, ignore_errors=True)
                else:
                    p.unlink(missing_ok=True)
        bin_dir = extracted / "bin"
        for p in list(bin_dir.iterdir()):
            if p.name != "python3.14":
                p.unlink(missing_ok=True)
        (bin_dir / "python3").symlink_to("python3.14")
        stdlib_dir = lib_dir / "python3.14"
        for dname in UNUSED_STDLIB_DIRS:
            shutil.rmtree(stdlib_dir / dname, ignore_errors=True)
        dynload = stdlib_dir / "lib-dynload"
        if dynload.is_dir():
            for p in list(dynload.iterdir()):
                if any(p.name.startswith(pref) for pref in (
                    "_tkinter", "_sqlite3", "_curses", "_dbm", "_xxtestfuzz", "xxsubtype", "_test", "_remote_debugging"
                )):
                    p.unlink(missing_ok=True)
        _strip_tree_pycache(stdlib_dir)
        shutil.move(str(extracted), str(dst_dir))
    make_executable(dst_dir / "bin" / "python3.14")
    return dst_dir


def stage_windows_python(dst_dir: Path) -> Path:
    """Extract and trim the self-contained Windows x86_64 CPython 3.14 runtime into dst_dir."""
    archive = fetch_python_archive("windows-x86_64")
    if dst_dir.exists():
        shutil.rmtree(dst_dir)
    with tempfile.TemporaryDirectory(prefix="nest-py-win-") as tmp:
        with tarfile.open(archive, "r:gz") as tf:
            tf.extractall(tmp, filter="tar")
        extracted = Path(tmp) / "python"
        for rel in ("include", "tcl", "Scripts"):
            shutil.rmtree(extracted / rel, ignore_errors=True)
        lib_dir = extracted / "Lib"
        for dname in UNUSED_STDLIB_DIRS:
            shutil.rmtree(lib_dir / dname, ignore_errors=True)
        dlls_dir = extracted / "DLLs"
        if dlls_dir.is_dir():
            for p in list(dlls_dir.iterdir()):
                if p.name in ("tcl90.dll", "tcl9tk90.dll", "sqlite3.dll") or any(
                    p.name.startswith(pref) for pref in (
                        "_tkinter", "_sqlite3", "_test", "_ctypes_test", "_remote_debugging", "xxlimited"
                    )
                ):
                    p.unlink(missing_ok=True)
        _strip_tree_pycache(lib_dir)
        shutil.move(str(extracted), str(dst_dir))
    return dst_dir


def read_version() -> str:
    src = LAUNCHER_PY.read_text(encoding="utf-8")
    m = re.search(r'^NEST_VERSION\s*=\s*"([^"]+)"', src, re.M)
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


def build_appimage(version: str, out_path: Path, tool: str, arch: str, linux_py_dir: Path | None = None) -> Path:
    icon_png = ensure_icon_png()
    out_path.parent.mkdir(parents=True, exist_ok=True)

    with tempfile.TemporaryDirectory(prefix="nest-appimage-") as tmp:
        staged_py = linux_py_dir if linux_py_dir is not None else stage_linux_python(Path(tmp) / "python-linux")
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

        # Application payload + bundled Python 3.14 runtime
        nest_share = appdir / "usr" / "share" / "nest"
        copy_launcher_tree(nest_share)
        shutil.copytree(staged_py, nest_share / "python", symlinks=True)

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

    digest = sha256_file(out_path)
    sha_file = out_path.parent / "SHA256SUMS.txt"
    sha_file.write_text(f"{digest}  {out_path.name}\n", encoding="utf-8", newline="\n")
    print(f"Built {out_path} ({out_path.stat().st_size / 1e6:.2f} MB)")
    print(f"SHA256: {digest}")
    return out_path


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description="Build the self-contained NEST Program Linux AppImage")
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
