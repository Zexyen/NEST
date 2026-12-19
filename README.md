# NEST — Nest Program

Launcher for the PlayStation 1, PlayStation 2, and PlayStation Portable *Armored Core* static recompilation projects, built on the **Affogato** Python standard-library architecture.

## What it does

- **Collection UI**: HD-collection style title selector across all 11 *Armored Core* titles (4 eras), with an AC6-inspired `MAIN SYSTEM` initialization sequence, native 16:9 / 16:10 / Ultrawide (21:9 & 32:9) scaling, full-bleed cover art, per-game accent tinting (`--acc`), Mission Briefing, Title screen, keyboard, mouse, and gamepad support.
- **Per-Game Preview Music**: Smooth Web Audio crossfading across 30-second faded preview tracks for all 11 titles on hover/selection, synced with Master Volume and mutable from the topbar (`scripts/prepare_music.py` trims and encodes custom tracks).
- **Individual Port Downloads & Updates**: Checks GitHub Releases for individual recomp projects (**Phobos** / `Zexyen/Phobos` and **Deimos** / `Zexyen/Deimos` today, extensible via `launcher/catalog.json`), verifies SHA-256 checksums, unpacks safely, and updates in place without touching your saves or settings.
- **Direct Game Launch**: Launches downloaded ports directly via `--no-launcher --game <disc> --data <game_data>` (with `PS2HOST_NO_LAUNCHER=1`), skipping individual launcher windows while tracking play time.
- **Unified Settings Platform**: Configure Display, Graphics, Audio, Controls, Keyboard bindings, and Mods once in **ALL GAMES (UNIFIED)** mode and sync them automatically into every installed game's `pc_settings.ini`, or switch any title to custom per-game overrides.
- **Initial Setup & Disc Verification**: Native file/folder pickers, pure-Python ISO9660 / BIN+CUE (and optional `libchdr` CHD) verification (`SYSTEM.CNF` + SHA-256 for PS2, `SYSTEM.CNF` for PS1, `PARAM.SFO` for PSP), and a shared **Disc Folder** auto-scanner.
- **Custom Cover Art & Overrides**: Supports bundled covers, procedural SVG fallbacks, and user-supplied `.png`/`.jpg`/`.webp` overrides from `<data-dir>/covers/<id>.*`, sidecar files next to disc images, or the Mission Briefing cover picker.

## Quick start

Prebuilt releases for **Linux** (`.AppImage` and `.tar.gz`) and **Windows** (`.zip`) bundle a self-contained **Python 3.14** runtime — no Python installation or third-party packages required.

- **Linux (AppImage):** make `NEST-*-linux-x64.AppImage` executable and run it.
- **Linux (portable):** extract `NEST-*-linux-x64.tar.gz` and run `./run.sh`.
- **Windows (portable):** extract `NEST-*-windows-x64.zip` and run `NEST.bat`.

### Running from source

Requires **Python 3.10+** (standard library only, no third-party dependencies).

```bash
python3 nest.py
```

### Useful flags

```bash
python3 nest.py --fullscreen                  # Launch the app window in fullscreen mode
python3 nest.py --port 8765 --no-window       # Serve on a fixed localhost port without launching a browser
python3 nest.py --data-dir ./nest-data        # Use a custom directory for downloads, saves, and settings
python3 nest.py --title-screen                # Start on the Title attract screen
python3 nest.py --no-update-check             # Skip GitHub release checks at startup
```

## Running tests

```bash
python3 -m unittest discover -s launcher -v
```

## License

MIT License. Embedded **Orbitron** and **Rajdhani** fonts are licensed under the SIL Open Font License (see `launcher/ui/fonts/OFL-*.txt`).
