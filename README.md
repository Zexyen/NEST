# NEST — Nest Program

Launcher for the PlayStation 1, PlayStation 2, and PlayStation Portable *Armored Core* static recompilation projects. Built as a single self-contained native **Rust** binary with its own window (egui), with fonts, bundled covers, and preview music embedded directly in the executable. No browser or other runtime is needed.

![NEST collection screen](docs/screenshots/collection.webp)

<table>
  <tr>
    <td><img src="docs/screenshots/title.webp" alt="Title screen"></td>
    <td><img src="docs/screenshots/briefing.webp" alt="Mission Briefing"></td>
  </tr>
  <tr>
    <td><img src="docs/screenshots/settings.webp" alt="Unified settings"></td>
    <td><img src="docs/screenshots/mods.webp" alt="Mods"></td>
  </tr>
  <tr>
    <td colspan="2"><img src="docs/screenshots/discs.webp" alt="Disc library"></td>
  </tr>
</table>

## What it does

- **Collection UI**: HD-collection style title selector across all 11 *Armored Core* titles (4 eras), with an AC6-inspired `MAIN SYSTEM` initialization sequence, native 16:9 / 16:10 / Ultrawide (21:9 & 32:9) scaling, full-bleed cover art, per-game accent tinting, Mission Briefing, Title screen, keyboard, mouse, and gamepad support.
- **Per-Game Preview Music**: Smooth crossfading across 30-second faded preview tracks for all 11 titles on hover/selection, synced with Master Volume and mutable from the topbar (`scripts/prepare_music.py` trims and encodes custom tracks).
- **Individual Port Downloads & Updates**: Checks GitHub Releases for individual recomp projects (**Phobos** / `Zexyen/Phobos` and **Deimos** / `Zexyen/Deimos` today, extensible via `assets/catalog.json`) over pure-Rust TLS (`rustls` + embedded Mozilla root CAs), verifies SHA-256 checksums, unpacks safely, and updates in place without touching your saves or settings.
- **Direct Game Launch**: Launches downloaded ports directly via `--no-launcher --game <disc> --data <game_data>` (with `PS2HOST_NO_LAUNCHER=1`), skipping individual launcher windows while tracking play time, and closes the launcher automatically.
- **Unified Settings Platform**: Configure Display, Graphics, Audio, Controls, Keyboard bindings, and Mods once in **ALL GAMES (UNIFIED)** mode and sync them automatically into every installed game's `pc_settings.ini`, or switch any title to custom per-game overrides.
- **Initial Setup & Disc Verification**: Native file/folder pickers, pure-Rust ISO9660 / BIN+CUE / CHD v3–v5 (`zlib`, `lzma`, `zstd`, `huff`, `flac`, `cdzl`, `cdlz`, `cdzs`, `cdfl`) verification (`SYSTEM.CNF` + SHA-256 for PS2, `SYSTEM.CNF` for PS1, `PARAM.SFO` for PSP), and a shared **Disc Folder** auto-scanner.
- **Custom Cover Art & Overrides**: Supports bundled covers and user-supplied `.png`/`.jpg`/`.webp` overrides from `<data-dir>/covers/<id>.*`, sidecar files next to disc images, or the Mission Briefing cover picker.

## Quick start

Releases ship as a single self-contained native binary — no Python or external runtimes required.

- **Linux (AppImage):** make `NEST-*-linux-x64.AppImage` executable and run it.
- **Linux (portable):** extract `NEST-*-linux-x64.tar.gz` and run `./nest`.
- **Windows:** extract `NEST-*-windows-x64.zip` and run `nest.exe`.

### Updates

NEST checks `Zexyen/NEST` releases on startup (unless `--no-update-check` is passed or update checks are turned off in Settings). When a newer version is out, an **UPDATE** button shows in the top bar: it downloads the package for how you run NEST (AppImage, tarball or Windows zip), verifies its SHA-256, swaps it in place and offers **RESTART TO UPDATE**. While the repository is private, set `NEST_GITHUB_TOKEN` to a token with read access.

### Releasing

Bump `version` in `Cargo.toml`, commit, then push a matching tag (`git tag v0.2.0 && git push origin v0.2.0`). `.github/workflows/release.yml` runs the tests, builds the Linux AppImage and tarball and the Windows zip and publishes the GitHub release.

### Building from source

Requires **Rust 1.95+** (`cargo`). The Linux binary needs `libasound2` and `libudev1` at runtime (already present on most desktops).

```bash
cargo build --release   # Linux needs the ALSA and udev headers: libasound2-dev libudev-dev
./target/release/nest
```

### Useful flags

```bash
./target/release/nest --fullscreen                  # Launch the app window in fullscreen mode
./target/release/nest --data-dir ./nest-data        # Use a custom directory for downloads, saves, and settings
./target/release/nest --title-screen                # Start on the Title attract screen
./target/release/nest --no-update-check             # Skip GitHub release checks at startup
```

## Running tests

```bash
cargo test
```

## License

MIT License. Embedded **Orbitron** and **Rajdhani** fonts are licensed under the SIL Open Font License (see `assets/fonts/OFL-*.txt`).
