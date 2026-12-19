#!/usr/bin/env python3
"""Build self-contained NEST Program Linux release artifacts from the Rust binary.

Produces:
  - NEST-<version>-linux-x64.AppImage
  - NEST-<version>-linux-x64.tar.gz
  - SHA256SUMS.txt

Note: Windows x64 binaries (NEST-<version>-windows-x64.zip) should be built on
Windows or with the x86_64-pc-windows-gnu/msvc Rust target installed.
"""

from __future__ import annotations

import argparse
import io
import platform
import sys
import tarfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent
if str(HERE) not in sys.path:
    sys.path.insert(0, str(HERE))

import build_appimage as appimage_mod  # noqa: E402


def build_tar_gz(version: str, out_path: Path, arch_suffix: str, binary: Path) -> Path:
    top = f"NEST-{version}-linux-{arch_suffix}"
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

        add_bytes("nest", binary.read_bytes(), 0o755)
        for fname in ("LICENSE", "README.md"):
            src = REPO / fname
            if src.is_file():
                add_bytes(fname, src.read_bytes(), 0o644)

    print(f"Built {out_path} ({out_path.stat().st_size / 1e6:.2f} MB)")
    return out_path


def write_checksums(paths: list[Path], out_dir: Path) -> Path:
    lines = [f"{appimage_mod.sha256_file(p)}  {p.name}" for p in sorted(paths, key=lambda x: x.name)]
    sha_path = out_dir / "SHA256SUMS.txt"
    sha_path.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
    print(f"Wrote {sha_path}:")
    for line in lines:
        print(f"  {line}")
    return sha_path


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description="Build self-contained NEST Program Linux release packages")
    parser.add_argument("--version", default=appimage_mod.read_version(), help="release version string")
    parser.add_argument("--arch", default=platform.machine() or "x86_64", help="Linux AppImage ARCH")
    parser.add_argument("--out-dir", default=str(REPO / "dist"), help="output directory for release artifacts")
    parser.add_argument("--appimagetool", default=None, help="explicit path to appimagetool")
    parser.add_argument("--skip-build", action="store_true", help="reuse existing target/release/nest binary")
    args = parser.parse_args(argv)

    out_dir = Path(args.out_dir).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    arch_suffix = "x64" if args.arch == "x86_64" else args.arch

    appimage_path = out_dir / f"NEST-{args.version}-linux-{arch_suffix}.AppImage"
    targz_path = out_dir / f"NEST-{args.version}-linux-{arch_suffix}.tar.gz"

    appimage_mod.ensure_icon_png()
    tool = appimage_mod.find_appimagetool(args.appimagetool)
    binary = appimage_mod.build_rust_binary(skip_build=args.skip_build)

    appimage_mod.build_appimage(args.version, appimage_path, tool, args.arch, binary)
    build_tar_gz(args.version, targz_path, arch_suffix, binary)
    write_checksums([appimage_path, targz_path], out_dir)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
