"""Unit and integration tests for the NEST Unified Launcher backend (no network required).

    python3 -m unittest discover -s launcher -v
"""

from __future__ import annotations

import binascii
import hashlib
import http.client
import io
import json
import lzma
import os
import struct
import sys
import tarfile
import tempfile
import threading
import time
import unittest
import zlib
from unittest import mock

HERE = os.path.dirname(os.path.abspath(__file__))
if HERE not in sys.path:
    sys.path.insert(0, HERE)

import disc as disc_mod  # noqa: E402
import nest_launcher as nl  # noqa: E402


def _both32(val: int) -> bytes:
    return struct.pack("<I", val) + struct.pack(">I", val)


def _both16(val: int) -> bytes:
    return struct.pack("<H", val) + struct.pack(">H", val)


def _dir_record(name: bytes, lba: int, size: int, is_dir: bool = False) -> bytes:
    flags = disc_mod.FLAG_DIRECTORY if is_dir else 0
    rec = bytearray(33 + len(name))
    rec[2:10] = _both32(lba)
    rec[10:18] = _both32(size)
    rec[25] = flags
    rec[28:32] = _both16(1)
    rec[32] = len(name)
    rec[33:33 + len(name)] = name
    if len(rec) % 2:
        rec.append(0)
    rec[0] = len(rec)
    return bytes(rec)


def build_synthetic_iso(files: dict[str, bytes]) -> bytes:
    """Create a minimal valid ISO9660 image containing root-level files."""
    sector_size = disc_mod.SECTOR_SIZE
    root_lba = 18
    next_lba = 19
    file_entries = []
    file_blobs = []
    for fname, content in files.items():
        ident = (fname.upper() + ";1").encode("ascii")
        file_entries.append(_dir_record(ident, next_lba, len(content), is_dir=False))
        sectors = max(1, (len(content) + sector_size - 1) // sector_size)
        padded = content + b"\x00" * (sectors * sector_size - len(content))
        file_blobs.append((next_lba, padded))
        next_lba += sectors

    root_data = _dir_record(b"\x00", root_lba, sector_size, is_dir=True)
    root_data += _dir_record(b"\x01", root_lba, sector_size, is_dir=True)
    for rec in file_entries:
        root_data += rec
    root_sector = root_data.ljust(sector_size, b"\x00")

    # Primary Volume Descriptor at LBA 16
    pvd = bytearray(sector_size)
    pvd[0] = 1
    pvd[1:6] = b"CD001"
    pvd[6] = 1
    pvd[40:72] = b"ARMORED_CORE".ljust(32, b" ")
    pvd[80:88] = _both32(next_lba)
    pvd[128:132] = _both16(sector_size)
    pvd[156:190] = _dir_record(b"\x00", root_lba, sector_size, is_dir=True)

    # Volume Descriptor Set Terminator at LBA 17
    vdst = bytearray(sector_size)
    vdst[0] = 255
    vdst[1:6] = b"CD001"
    vdst[6] = 1

    buf = bytearray(next_lba * sector_size)
    buf[16 * sector_size:17 * sector_size] = pvd
    buf[17 * sector_size:18 * sector_size] = vdst
    buf[root_lba * sector_size:(root_lba + 1) * sector_size] = root_sector
    for lba, blob in file_blobs:
        buf[lba * sector_size:lba * sector_size + len(blob)] = blob
    return bytes(buf)


class IniTests(unittest.TestCase):
    def test_parse_and_format_affogato_compat(self):
        raw = ("\ufeffresolution = 4x \r\n# comment=1\n\n  vsync\t=on\r\n"
               "bind.keyboard.play.cross=SPACE\n").encode("utf-8")
        self.assertEqual(
            nl.parse_ini(raw),
            {"resolution": "4x", "vsync": "on", "bind.keyboard.play.cross": "SPACE"},
        )
        out = nl.format_ini({"vsync": "on", "aspect": "16:9"}, platform="linux")
        self.assertEqual(out, (nl.HEADER + "aspect=16:9\nvsync=on\n").encode())
        out_win = nl.format_ini({"vsync": "on", "aspect": "16:9"}, platform="windows")
        self.assertEqual(out_win, (nl.HEADER + "aspect=16:9\nvsync=on\n").replace("\n", "\r\n").encode())


class DiscTests(unittest.TestCase):
    def test_ps2_verification_and_folder_scan(self):
        with tempfile.TemporaryDirectory() as root:
            elf = b"\x7fELF-fake-ac2-payload"
            sha = hashlib.sha256(elf).hexdigest()
            iso_bytes = build_synthetic_iso({
                "SYSTEM.CNF": b"BOOT2 = cdrom0:\\SLUS_200.14;1\r\nVER = 1.00\r\n",
                "SLUS_200.14": elf,
            })
            iso_path = os.path.join(root, "AC2.iso")
            with open(iso_path, "wb") as handle:
                handle.write(iso_bytes)

            ok = disc_mod.check_disc(iso_path, "PS2", "SLUS_200.14", expected_sha256=sha)
            self.assertEqual(ok["status"], "verified")
            self.assertEqual(ok["boot"], "SLUS_200.14")
            self.assertEqual(ok["region"], "NTSC-U")

            bad_hash = disc_mod.check_disc(iso_path, "PS2", "SLUS_200.14", expected_sha256="0" * 64)
            self.assertEqual(bad_hash["status"], "bad_hash")

            wrong = disc_mod.check_disc(iso_path, "PS2", "SLUS_202.49")
            self.assertEqual(wrong["status"], "wrong_disc")

    def test_ps1_disc_detection(self):
        with tempfile.TemporaryDirectory() as root:
            iso_bytes = build_synthetic_iso({
                "SYSTEM.CNF": b"BOOT = cdrom:\\SCUS_941.82;1\r\n",
            })
            iso_path = os.path.join(root, "AC1.iso")
            with open(iso_path, "wb") as handle:
                handle.write(iso_bytes)
            res = disc_mod.check_disc(iso_path, "PS1", "SCUS_941.82")
            self.assertEqual(res["status"], "verified")
            self.assertEqual(res["boot"], "SCUS_941.82")

    @staticmethod
    def _build_chd_v5(payload: bytes, hunkbytes: int, unitbytes: int, codec: bytes, meta: list[tuple[bytes, bytes]] = ()) -> bytes:
        logicalbytes = len(payload)
        hunkcount = (logicalbytes + hunkbytes - 1) // hunkbytes
        padded = payload + b"\x00" * (hunkcount * hunkbytes - logicalbytes)

        def compress_hunk(raw: bytes) -> bytes:
            if codec == b"zlib":
                c = zlib.compressobj(6, zlib.DEFLATED, -15)
                return c.compress(raw) + c.flush()
            if codec == b"lzma":
                return lzma.compress(raw, format=lzma.FORMAT_RAW, filters=[{
                    "id": lzma.FILTER_LZMA1, "lc": 3, "lp": 0, "pb": 2, "dict_size": max(4096, len(raw)),
                }])
            if codec == b"zstd":
                from compression import zstd
                return zstd.compress(raw)
            frames = len(raw) // 2448
            ecc_bytes = (frames + 7) // 8
            complen_bytes = 2 if len(raw) < 65536 else 3
            ecc_flags = bytearray(ecc_bytes)
            base_buf = bytearray()
            sub_buf = bytearray()
            for f in range(frames):
                sec = bytearray(raw[f * 2448:f * 2448 + 2352])
                if sec[:12] == disc_mod.SYNC:
                    ecc_flags[f >> 3] |= 1 << (f & 7)
                    sec[:12] = b"\x00" * 12
                base_buf += sec
                sub_buf += raw[f * 2448 + 2352:(f + 1) * 2448]
            if codec == b"cdzl":
                cb = zlib.compressobj(6, zlib.DEFLATED, -15)
                comp_base = cb.compress(bytes(base_buf)) + cb.flush()
                cs = zlib.compressobj(6, zlib.DEFLATED, -15)
                comp_sub = cs.compress(bytes(sub_buf)) + cs.flush()
            elif codec == b"cdlz":
                comp_base = lzma.compress(bytes(base_buf), format=lzma.FORMAT_RAW, filters=[{
                    "id": lzma.FILTER_LZMA1, "lc": 3, "lp": 0, "pb": 2, "dict_size": max(4096, len(base_buf)),
                }])
                cs = zlib.compressobj(6, zlib.DEFLATED, -15)
                comp_sub = cs.compress(bytes(sub_buf)) + cs.flush()
            else:
                from compression import zstd
                comp_base = zstd.compress(bytes(base_buf))
                comp_sub = zstd.compress(bytes(sub_buf))
            return bytes(ecc_flags) + len(comp_base).to_bytes(complen_bytes, "big") + comp_base + comp_sub

        firstoffs = 124
        hunk_blobs = bytearray()
        seen = {}
        entries = []
        for i in range(hunkcount):
            raw = padded[i * hunkbytes:(i + 1) * hunkbytes]
            if raw in seen:
                entries.append((5, 0, seen[raw], 0))
            else:
                seen[raw] = i
                comp = compress_hunk(raw)
                crc = binascii.crc_hqx(raw, 0xFFFF)
                off = firstoffs + len(hunk_blobs)
                entries.append((0, len(comp), off, crc))
                hunk_blobs += comp

        rawmap = bytearray(hunkcount * 12)
        max_len, max_self = 1, 1
        for i, (ct, ln, off, crc) in enumerate(entries):
            b = i * 12
            rawmap[b] = ct
            rawmap[b + 1:b + 4] = ln.to_bytes(3, "big")
            rawmap[b + 4:b + 10] = off.to_bytes(6, "big")
            rawmap[b + 10:b + 12] = crc.to_bytes(2, "big")
            if ct <= 3:
                max_len = max(max_len, ln)
            elif ct == 5:
                max_self = max(max_self, off)

        mapcrc = binascii.crc_hqx(rawmap, 0xFFFF)
        lb, sb = max_len.bit_length(), max_self.bit_length()
        bw_buf, bw_bits, bw_out = 0, 0, bytearray()

        def write_bits(val: int, n: int) -> None:
            nonlocal bw_buf, bw_bits
            bw_buf = (bw_buf << n) | (val & ((1 << n) - 1))
            bw_bits += n
            while bw_bits >= 8:
                bw_bits -= 8
                bw_out.append((bw_buf >> bw_bits) & 0xFF)
                bw_buf &= (1 << bw_bits) - 1

        for _ in range(16):
            write_bits(4, 4)
        for ct, *_ in entries:
            write_bits(ct, 4)
        for ct, ln, off, crc in entries:
            if ct <= 3:
                write_bits(ln, lb)
                write_bits(crc, 16)
            elif ct == 5:
                write_bits(off, sb)
        if bw_bits:
            bw_out.append((bw_buf << (8 - bw_bits)) & 0xFF)
        cm = bytes(bw_out)

        mapoffset = firstoffs + len(hunk_blobs)
        mh = struct.pack(">I", len(cm)) + firstoffs.to_bytes(6, "big") + struct.pack(">HBBBB", mapcrc, lb, sb, 0, 0)
        metaoffset = (mapoffset + 16 + len(cm)) if meta else 0
        mb = bytearray()
        for idx, (tag, data) in enumerate(meta):
            nxt = (metaoffset + len(mb) + 16 + len(data)) if idx + 1 < len(meta) else 0
            mb += tag + struct.pack(">IQ", (1 << 24) | len(data), nxt) + data
        hdr = bytearray(124)
        hdr[0:8] = b"MComprHD"
        struct.pack_into(">II", hdr, 8, 124, 5)
        hdr[16:20] = codec
        struct.pack_into(">QQQII", hdr, 32, logicalbytes, mapoffset, metaoffset, hunkbytes, unitbytes)
        return bytes(hdr) + bytes(hunk_blobs) + mh + cm + bytes(mb)

    def test_pure_python_chd_v5_dvd_and_cd_verification(self):
        elf = b"\x7fELF-fake-ac2-chd-payload" * 100
        sha = hashlib.sha256(elf).hexdigest()
        iso_bytes = build_synthetic_iso({
            "SYSTEM.CNF": b"BOOT2 = cdrom0:\\SLUS_200.14;1\r\nVER = 1.00\r\n",
            "SLUS_200.14": elf,
        })
        with tempfile.TemporaryDirectory() as root:
            # DVD CHDs: lzma, zlib (and zstd on Python 3.14+)
            dvd_codecs = [b"lzma", b"zlib"]
            if sys.version_info >= (3, 14):
                dvd_codecs.append(b"zstd")
            for codec in dvd_codecs:
                chd_path = os.path.join(root, f"ac2_{codec.decode()}.chd")
                with open(chd_path, "wb") as handle:
                    handle.write(self._build_chd_v5(iso_bytes, 4096, 2048, codec))
                with mock.patch.object(disc_mod, "_try_load_libchdr", return_value=None):
                    res = disc_mod.check_disc(chd_path, "PS2", "SLUS_200.14", expected_sha256=sha)
                    self.assertEqual(res["status"], "verified", codec)
                    self.assertEqual(res["boot"], "SLUS_200.14")
                    self.assertEqual(res["sha256"], sha)

            # CD CHDs (MODE2_RAW + sync stripping + V-pregap): cdlz, cdzl (and cdzs on Python 3.14+)
            n_sec = len(iso_bytes) // 2048
            pregap = 2
            cd_frames = bytearray(pregap * 2448)
            for s in range(n_sec):
                raw_sec = bytearray(2352)
                raw_sec[0:12] = disc_mod.SYNC
                raw_sec[15] = 2
                raw_sec[24:24 + 2048] = iso_bytes[s * 2048:(s + 1) * 2048]
                cd_frames += raw_sec + b"\x00" * 96
            meta_str = f"TRACK:1 TYPE:MODE2_RAW SUBTYPE:NONE FRAMES:{pregap + n_sec} PREGAP:{pregap} PGTYPE:VMODE2 PGSUB:NONE POSTGAP:0\x00".encode()

            cd_codecs = [b"cdlz", b"cdzl"]
            if sys.version_info >= (3, 14):
                cd_codecs.append(b"cdzs")
            for codec in cd_codecs:
                chd_path = os.path.join(root, f"ac2_{codec.decode()}.chd")
                with open(chd_path, "wb") as handle:
                    handle.write(self._build_chd_v5(bytes(cd_frames), 4 * 2448, 2448, codec, meta=[(b"CHT2", meta_str)]))
                with mock.patch.object(disc_mod, "_try_load_libchdr", return_value=None):
                    res = disc_mod.check_disc(chd_path, "PS2", "SLUS_200.14", expected_sha256=sha)
                    self.assertEqual(res["status"], "verified", codec)
                    self.assertEqual(res["boot"], "SLUS_200.14")
                    self.assertEqual(res["sha256"], sha)
                    insp = disc_mod.inspect_disc(chd_path)
                    self.assertEqual(insp["platform"], "PS2")
                    self.assertEqual(insp["boot"], "SLUS_200.14")

    def test_pure_python_chd_v4_zlib(self):
        iso_bytes = build_synthetic_iso({
            "SYSTEM.CNF": b"BOOT = cdrom:\\SCUS_941.82;1\r\n",
        })
        hunkbytes = 4096
        hunkcount = (len(iso_bytes) + hunkbytes - 1) // hunkbytes
        padded = iso_bytes + b"\x00" * (hunkcount * hunkbytes - len(iso_bytes))
        data_offset = 108 + hunkcount * 16 + 16
        blobs = bytearray()
        map_bytes = bytearray()
        for i in range(hunkcount):
            raw = padded[i * hunkbytes:(i + 1) * hunkbytes]
            if raw == b"\x00" * hunkbytes:
                # MINI hunk (all zeros)
                map_bytes += struct.pack(">QIHBB", 0, 0, 0, 0, 3)
            else:
                c = zlib.compressobj(6, zlib.DEFLATED, -15)
                comp = c.compress(raw) + c.flush()
                off = data_offset + len(blobs)
                blobs += comp
                map_bytes += struct.pack(">QIHBB", off, 0, len(comp) & 0xFFFF, (len(comp) >> 16) & 0xFF, 1)
        hdr = bytearray(108)
        hdr[0:8] = b"MComprHD"
        struct.pack_into(">IIIIIQQI", hdr, 8, 108, 4, 0, 1, hunkcount, len(iso_bytes), 0, hunkbytes)
        blob = bytes(hdr) + bytes(map_bytes) + b"EndOfListCookie " + bytes(blobs)
        with tempfile.TemporaryDirectory() as root:
            chd_path = os.path.join(root, "ac1_v4.chd")
            with open(chd_path, "wb") as handle:
                handle.write(blob)
            with mock.patch.object(disc_mod, "_try_load_libchdr", return_value=None):
                res = disc_mod.check_disc(chd_path, "PS1", "SCUS_941.82")
                self.assertEqual(res["status"], "verified")
                self.assertEqual(res["boot"], "SCUS_941.82")

    def test_pure_python_chd_cdfl_flac_decoder(self):
        # Verify raw FLAC frame decoding (CONSTANT + VERBATIM subframes) inside cdfl hunks
        # Build a 1-frame (588 stereo PCM frames = 2352 bytes) raw FLAC frame with CONSTANT ch0=0x1234 and CONSTANT ch1=-0x0102
        bw_buf, bw_bits, bw_out = 0, 0, bytearray()

        def wb(val: int, n: int) -> None:
            nonlocal bw_buf, bw_bits
            bw_buf = (bw_buf << n) | (val & ((1 << n) - 1))
            bw_bits += n
            while bw_bits >= 8:
                bw_bits -= 8
                bw_out.append((bw_buf >> bw_bits) & 0xFF)
                bw_buf &= (1 << bw_bits) - 1

        wb(0x3FFE, 14)  # sync
        wb(0, 1)        # reserved
        wb(0, 1)        # fixed blocksize
        wb(7, 4)        # 16-bit blocksize follows
        wb(9, 4)        # 44.1 kHz
        wb(1, 4)        # 2ch independent
        wb(4, 3)        # 16-bit
        wb(0, 1)        # reserved
        wb(0, 8)        # frame 0 (UTF-8)
        wb(588 - 1, 16) # blocksize = 588
        wb(0, 8)        # header CRC-8 (not checked)
        # Subframe 0: CONSTANT 0x1234
        wb(0, 1); wb(0, 6); wb(0, 1); wb(0x1234, 16)
        # Subframe 1: CONSTANT -0x0102 (0xFEFE)
        wb(0, 1); wb(0, 6); wb(0, 1); wb(0xFEFE, 16)
        if bw_bits:
            bw_out.append((bw_buf << (8 - bw_bits)) & 0xFF)
        bw_out += b"\x00\x00"  # footer CRC-16

        hunk = disc_mod._decompress_cdfl(bytes(bw_out), 2448)
        self.assertEqual(len(hunk), 2448)
        # Big-endian stereo 16-bit PCM repeated 588 times
        self.assertEqual(hunk[:2352], b"\x12\x34\xfe\xfe" * 588)


class UnifiedSettingsTests(unittest.TestCase):
    def test_unified_sync_and_compatibility_and_overrides(self):
        with tempfile.TemporaryDirectory() as root:
            launcher = nl.NestLauncher(data_dir=root)
            # Pre-seed an unknown HUD coordinate key in Phobos's pc_settings.ini
            os.makedirs(launcher.game_data_dir("ac2"), exist_ok=True)
            nl.write_settings(launcher.game_settings_path("ac2"), {"hud.radar.x": "0.88"})

            # Set unified resolution and classic_analog layout
            launcher.set_unified_setting({"key": "resolution", "value": "6x"})
            launcher.set_unified_setting({"key": "controller_layout", "value": "classic_analog"})

            ac2_vals = nl.read_settings(launcher.game_settings_path("ac2"))
            aa_vals = nl.read_settings(launcher.game_settings_path("aa"))

            self.assertEqual(ac2_vals["resolution"], "6x")
            self.assertEqual(aa_vals["resolution"], "6x")
            # Phobos supports classic_analog; Deimos falls back cleanly to classic
            self.assertEqual(ac2_vals["controller_layout"], "classic_analog")
            self.assertEqual(aa_vals["controller_layout"], "classic")
            # Unknown HUD key was preserved!
            self.assertEqual(ac2_vals["hud.radar.x"], "0.88")
            # Child update checks stay disabled under NEST
            self.assertEqual(ac2_vals["update_check"], "off")
            self.assertEqual(aa_vals["update_check"], "off")

            # Custom per-game override on Deimos detaches it from unified updates
            launcher.set_game_setting({"game": "aa", "key": "resolution", "value": "2x"})
            self.assertFalse(launcher._game_cfg("aa")["use_unified_settings"])

            launcher.set_unified_setting({"key": "resolution", "value": "4x"})
            self.assertEqual(nl.read_settings(launcher.game_settings_path("ac2"))["resolution"], "4x")
            self.assertEqual(nl.read_settings(launcher.game_settings_path("aa"))["resolution"], "2x")

            # Re-attaching Deimos back to Unified syncs immediately
            launcher.set_game_settings_mode({"game": "aa", "mode": "unified"})
            self.assertEqual(nl.read_settings(launcher.game_settings_path("aa"))["resolution"], "4x")

            # Automatic AC2 save link for Deimos when Phobos memcard exists
            phobos_mc = os.path.join(launcher.game_data_dir("ac2"), "memcard")
            os.makedirs(phobos_mc, exist_ok=True)
            launcher.sync_all_games()
            self.assertEqual(nl.read_settings(launcher.game_settings_path("aa")).get("ac2_save_dir"), phobos_mc)


class DownloaderAndLaunchTests(unittest.TestCase):
    def test_release_selection_and_download_install(self):
        with tempfile.TemporaryDirectory() as root:
            launcher = nl.NestLauncher(data_dir=root)
            # Build a fake tar.gz archive containing AC2-PC-0.1.8/ac2
            tar_buf = io.BytesIO()
            with tarfile.open(fileobj=tar_buf, mode="w:gz") as tf:
                payload = b"#!/bin/sh\nexit 0\n"
                ti = tarfile.TarInfo("AC2-PC-0.1.8/ac2")
                ti.size = len(payload)
                ti.mode = 0o755
                tf.addfile(ti, io.BytesIO(payload))
            archive_bytes = tar_buf.getvalue()
            archive_sha = hashlib.sha256(archive_bytes).hexdigest()

            fake_releases = [{
                "tag_name": "v0.1.8",
                "name": "Phobos v0.1.8",
                "draft": False,
                "prerelease": False,
                "html_url": "https://github.com/Zexyen/Phobos/releases/tag/v0.1.8",
                "body": "- Native 4K\n- HDR10",
                "assets": [{
                    "name": "AC2-PC-0.1.8-linux-x64.tar.gz",
                    "browser_download_url": "https://github.com/Zexyen/Phobos/releases/download/v0.1.8/AC2-PC-0.1.8-linux-x64.tar.gz",
                    "url": "https://api.github.com/repos/Zexyen/Phobos/releases/assets/1",
                    "size": len(archive_bytes),
                    "digest": "sha256:" + archive_sha,
                }],
            }]

            def fake_get(url, ua, api_json=False, timeout=10.0, token="", cancel=None, on_chunk=None):
                if api_json:
                    return json.dumps(fake_releases).encode()
                if on_chunk:
                    on_chunk(archive_bytes, len(archive_bytes))
                    return b""
                return archive_bytes

            with mock.patch.object(nl, "PLATFORM", "linux"), mock.patch.object(nl, "_github_get", side_effect=fake_get):
                picked = nl.select_release(fake_releases, "", "AC2-PC", platform="linux")
                self.assertTrue(picked["update_available"])
                self.assertEqual(picked["release"]["asset_name"], "AC2-PC-0.1.8-linux-x64.tar.gz")

                launcher._run_game_install("ac2", None)
                exe = launcher.find_game_exe("ac2")
                self.assertIsNotNone(exe)
                self.assertTrue(os.path.isfile(exe))
                self.assertEqual(launcher._game_cfg("ac2")["installed_version"], "0.1.8")

    def test_direct_launch_passes_no_launcher_and_data_dir(self):
        with tempfile.TemporaryDirectory() as root:
            launcher = nl.NestLauncher(data_dir=root)
            bin_dir = launcher.game_bin_dir("ac2")
            os.makedirs(bin_dir, exist_ok=True)
            exe = os.path.join(bin_dir, "ac2.exe" if nl.PLATFORM == "windows" else "ac2")
            with open(exe, "wb") as handle:
                handle.write(b"fake")
            os.chmod(exe, 0o755)

            disc_path = os.path.join(root, "ac2.iso")
            with open(disc_path, "wb") as handle:
                handle.write(b"fake")
            launcher._game_cfg("ac2")["disc_path"] = disc_path

            fake_proc = mock.MagicMock()
            fake_proc.pid = 42424
            fake_proc.poll.return_value = 0
            fake_proc.wait.return_value = 0

            verified = {"path": disc_path, "status": "verified", "size": 4, "boot": "SLUS_200.14", "region": "NTSC-U", "sha256": None, "message": "ok"}
            with mock.patch.object(launcher, "game_disc", return_value=verified), \
                 mock.patch.object(nl.subprocess, "Popen", return_value=fake_proc) as popen_mock:
                res = launcher.play_game({"game": "ac2"})
                self.assertTrue(res["ok"])
                cmd = popen_mock.call_args[0][0]
                env = popen_mock.call_args[1]["env"]
                self.assertEqual(cmd, [exe, "--no-launcher", "--game", disc_path, "--data", launcher.game_data_dir("ac2")])
                self.assertEqual(env["PS2HOST_NO_LAUNCHER"], "1")
                self.assertEqual(env["RECOMPLAUNCHER"], "1")


class HttpApiTests(unittest.TestCase):
    def test_server_auth_state_and_cover_serving(self):
        with tempfile.TemporaryDirectory() as root:
            launcher = nl.NestLauncher(data_dir=root)
            cover_path = os.path.join(launcher.covers_dir, "ac2.png")
            with open(cover_path, "wb") as handle:
                handle.write(b"\x89PNG\r\n\x1a\nFAKEPNG")

            server = nl.make_server(launcher, port=0)
            port = server.server_address[1]
            t = threading.Thread(target=server.serve_forever, daemon=True)
            t.start()
            try:
                conn = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
                # Index serves HTML with injected token
                conn.request("GET", "/")
                resp = conn.getresponse()
                html = resp.read().decode("utf-8")
                self.assertEqual(resp.status, 200)
                self.assertIn(server.token, html)

                # Missing token rejected
                conn.request("GET", "/api/state")
                resp = conn.getresponse()
                resp.read()
                self.assertEqual(resp.status, 403)

                # Bad Host rejected (DNS rebinding guard)
                conn.request("GET", "/api/state", headers={"Host": "evil.example", "X-Affogato-Token": server.token})
                resp = conn.getresponse()
                resp.read()
                self.assertEqual(resp.status, 403)

                # Valid token returns full 11-title Collection state
                conn.request("GET", "/api/state", headers={"X-Affogato-Token": server.token})
                resp = conn.getresponse()
                state = json.loads(resp.read().decode("utf-8"))
                self.assertEqual(resp.status, 200)
                self.assertEqual(len(state["titles"]), 11)
                self.assertEqual(len(state["eras"]), 4)
                ac2 = next(x for x in state["titles"] if x["id"] == "ac2")
                self.assertTrue(ac2["cover_url"].startswith("/api/cover/ac2"))
                self.assertFalse(ac2["has_custom_cover"])

                # Bundled covers resolve for all 7 bundled games
                for gid in ("ac1", "ac2", "aa", "ac3", "sl", "nb", "lr"):
                    entry = next(x for x in state["titles"] if x["id"] == gid)
                    self.assertTrue(entry["cover_url"] and entry["cover_url"].startswith(f"/api/cover/{gid}"), gid)

                # Custom cover art in data_dir/covers overrides bundled cover and serves cleanly
                conn.request("GET", "/api/cover/ac2")
                resp = conn.getresponse()
                img = resp.read()
                self.assertEqual(resp.status, 200)
                self.assertEqual(resp.getheader("Content-Type"), "image/png")
                self.assertEqual(img, b"\x89PNG\r\n\x1a\nFAKEPNG")

                # Bundled cover (no override in data_dir) serves actual PNG bytes
                conn.request("GET", "/api/cover/aa")
                resp = conn.getresponse()
                aa_img = resp.read()
                self.assertEqual(resp.status, 200)
                self.assertEqual(resp.getheader("Content-Type"), "image/png")
                self.assertTrue(aa_img.startswith(b"\x89PNG\r\n\x1a\n"))

                # Bundled preview music for all 11 titles is exposed in state and served
                for gid in ("ac1", "pp", "moa", "ac2", "aa", "ac3", "sl", "nx", "nb", "ff", "lr"):
                    entry = next(x for x in state["titles"] if x["id"] == gid)
                    self.assertTrue(entry["music_url"] and entry["music_url"].startswith(f"/api/music/{gid}"), gid)
                    conn.request("GET", f"/api/music/{gid}")
                    resp = conn.getresponse()
                    ogg = resp.read()
                    self.assertEqual(resp.status, 200, gid)
                    self.assertEqual(resp.getheader("Content-Type"), "audio/ogg", gid)
                    self.assertTrue(ogg.startswith(b"OggS"), gid)

                # Custom override in data_dir/music takes precedence over bundled tracks
                custom_music = os.path.join(launcher.music_dir, "ac2.ogg")
                with open(custom_music, "wb") as handle:
                    handle.write(b"OggS-CUSTOM-AC2")
                conn.request("GET", "/api/music/ac2")
                resp = conn.getresponse()
                ac2_ogg = resp.read()
                self.assertEqual(resp.status, 200)
                self.assertEqual(ac2_ogg, b"OggS-CUSTOM-AC2")

                # Unknown game returns 404
                conn.request("GET", "/api/music/nonexistent")
                resp = conn.getresponse()
                resp.read()
                self.assertEqual(resp.status, 404)

                # Favorite toggle works via API
                body = json.dumps({"game": "ac2"})
                conn.request("POST", "/api/game/favorite", body=body, headers={
                    "X-Affogato-Token": server.token,
                    "Content-Type": "application/json",
                })
                resp = conn.getresponse()
                fav = json.loads(resp.read().decode("utf-8"))
                self.assertEqual(resp.status, 200)
                self.assertTrue(fav["favorite"])
            finally:
                server.shutdown()
                server.server_close()

    def test_initial_window_size_aspect_ratios(self):
        self.assertEqual(nl.initial_window_size((1920, 1080)), (1600, 900))
        self.assertEqual(nl.initial_window_size((1920, 1200)), (1600, 1000))
        self.assertEqual(nl.initial_window_size((2560, 1600)), (1600, 1000))
        self.assertEqual(nl.initial_window_size((1280, 800)), (1280, 800))
        uw21 = nl.initial_window_size((3440, 1440))
        self.assertAlmostEqual(uw21[0] / uw21[1], 3440 / 1440, places=2)
        self.assertEqual(uw21[1], 900)
        uw32 = nl.initial_window_size((5120, 1440))
        self.assertAlmostEqual(uw32[0] / uw32[1], 5120 / 1440, places=2)
        self.assertEqual(uw32[1], 900)

    def test_play_game_api_closes_launcher(self):
        with tempfile.TemporaryDirectory() as root:
            launcher = nl.NestLauncher(data_dir=root)
            bin_dir = launcher.game_bin_dir("ac2")
            os.makedirs(bin_dir, exist_ok=True)
            exe = os.path.join(bin_dir, "ac2.exe" if nl.PLATFORM == "windows" else "ac2")
            with open(exe, "wb") as handle:
                handle.write(b"fake")
            os.chmod(exe, 0o755)

            disc_path = os.path.join(root, "ac2.iso")
            with open(disc_path, "wb") as handle:
                handle.write(b"fake")
            launcher._game_cfg("ac2")["disc_path"] = disc_path

            fake_proc = mock.MagicMock()
            fake_proc.pid = 42425
            fake_proc.poll.return_value = 0
            fake_proc.wait.return_value = 0
            verified = {"path": disc_path, "status": "verified", "size": 4, "boot": "SLUS_200.14", "region": "NTSC-U", "sha256": None, "message": "ok"}

            server = nl.make_server(launcher, port=0)
            port = server.server_address[1]
            t = threading.Thread(target=server.serve_forever, daemon=True)
            t.start()
            try:
                conn = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
                with mock.patch.object(launcher, "game_disc", return_value=verified), \
                     mock.patch.object(nl.subprocess, "Popen", return_value=fake_proc):
                    conn.request(
                        "POST",
                        "/api/game/play",
                        body=json.dumps({"game": "ac2"}),
                        headers={"X-Affogato-Token": server.token, "Content-Type": "application/json"},
                    )
                    resp = conn.getresponse()
                    data = json.loads(resp.read().decode("utf-8"))
                    self.assertEqual(resp.status, 200)
                    self.assertTrue(data["ok"])
                    self.assertTrue(data["closing"])
                    self.assertTrue(server.exit.wait(timeout=2.0))
            finally:
                server.shutdown()
                server.server_close()


if __name__ == "__main__":
    unittest.main()
