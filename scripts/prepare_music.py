#!/usr/bin/env python3
"""Trim and fade a music track into a 30-second NEST preview clip (.ogg Vorbis).

Usage:
    python3 scripts/prepare_music.py <game_id> <input_audio> [--start 0] [--duration 30] [--fade-in 1.8] [--fade-out 2.8]
"""

from __future__ import annotations

import argparse
import os
import shutil
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(HERE)
MUSIC_DIR = os.path.join(REPO, "assets", "ui", "music")


def prepare_track(
    game_id: str,
    src_path: str,
    *,
    start: float = 0.0,
    duration: float = 30.0,
    fade_in: float = 1.8,
    fade_out: float = 2.8,
    bitrate: str = "160k",
    out_dir: str = MUSIC_DIR,
) -> str:
    ffmpeg = shutil.which("ffmpeg")
    if not ffmpeg:
        raise RuntimeError("ffmpeg is required on PATH.")
    src_path = os.path.abspath(os.path.expanduser(src_path))
    if not os.path.isfile(src_path):
        raise FileNotFoundError(f"Input audio not found: {src_path}")

    os.makedirs(out_dir, exist_ok=True)
    out_path = os.path.join(out_dir, f"{game_id}.ogg")
    fade_out_start = max(0.0, duration - fade_out)

    filters = []
    if fade_in > 0:
        filters.append(f"afade=t=in:st=0:d={fade_in:.3f}:curve=qsin")
    if fade_out > 0:
        filters.append(f"afade=t=out:st={fade_out_start:.3f}:d={fade_out:.3f}:curve=qsin")

    cmd = [
        ffmpeg,
        "-y",
        "-hide_banner",
        "-loglevel", "error",
        "-ss", f"{start:.3f}",
        "-i", src_path,
        "-t", f"{duration:.3f}",
        "-vn",
        "-sn",
        "-dn",
        "-map_metadata", "-1",
    ]
    if filters:
        cmd += ["-af", ",".join(filters)]
    cmd += [
        # Vorbis, not Opus: the native GUI's audio decoder (rodio) has no Opus support.
        "-c:a", "libvorbis",
        "-b:a", bitrate,
        out_path,
    ]
    subprocess.run(cmd, check=True)
    return out_path


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Prepare a 30s faded preview track for NEST.")
    parser.add_argument("game_id", help="NEST game id (e.g. ac1, pp, moa, ac2, aa, ac3, sl, nx, nb, ff, lr, ac4, fa, ac5, vd)")
    parser.add_argument("input", help="Source audio file (FLAC, MP3, WAV, OGG, etc.)")
    parser.add_argument("--start", type=float, default=0.0, help="Start offset in seconds (default: 0)")
    parser.add_argument("--duration", type=float, default=30.0, help="Clip length in seconds (default: 30)")
    parser.add_argument("--fade-in", type=float, default=1.8, help="Fade-in length in seconds (default: 1.8)")
    parser.add_argument("--fade-out", type=float, default=2.8, help="Fade-out length in seconds (default: 2.8)")
    parser.add_argument("--bitrate", default="160k", help="Vorbis bitrate (default: 160k)")
    args = parser.parse_args(argv)

    out = prepare_track(
        args.game_id,
        args.input,
        start=args.start,
        duration=args.duration,
        fade_in=args.fade_in,
        fade_out=args.fade_out,
        bitrate=args.bitrate,
    )
    print(out)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
