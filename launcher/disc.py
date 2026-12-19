"""Self-contained disc image reader and verifier for PS1, PS2, and PSP dumps.

Supports plain .iso (2048-byte sectors), raw CD .bin (2352-byte Mode 1 / Mode 2
sectors) and .cue sheets pointing to them using Python's standard library only,
plus optional .chd support via libchdr when installed on the system.
"""

from __future__ import annotations

import ctypes
import ctypes.util
import dataclasses
import hashlib
import io
import os
import re
import shlex
import struct
import sys
import threading
from typing import BinaryIO, Iterator

SECTOR_SIZE = 2048
RAW_SIZE = 2352
SYSTEM_AREA_SECTORS = 16
SYNC = b"\x00" + b"\xff" * 10 + b"\x00"
CHD_MAGIC = b"MComprHD"
CHD_FRAME = 2448
CHD_SECTORS = {"MODE1": 2048, "MODE2_FORM1": 2048, "MODE1_RAW": 2352, "MODE2_RAW": 2352}
CHD_OPEN_READ = 1

VD_PRIMARY = 1
VD_TERMINATOR = 255
FLAG_DIRECTORY = 1 << 1

REGIONS = {
    "SLUS": "NTSC-U", "SCUS": "NTSC-U", "ULUS": "NTSC-U", "UCUS": "NTSC-U",
    "SLES": "PAL", "SCES": "PAL", "ULES": "PAL", "UCES": "PAL",
    "SLPS": "NTSC-J", "SLPM": "NTSC-J", "SCPS": "NTSC-J", "ULJM": "NTSC-J", "ULJS": "NTSC-J", "UCJS": "NTSC-J",
}

DISC_EXTENSIONS = (".iso", ".chd", ".cue", ".bin")


class DiscImageError(Exception):
    """Raised when a file is not a disc image this module understands."""


class ChdError(OSError):
    """Raised when a CHD image cannot be read."""


class IsoError(Exception):
    """Raised when an image is not a well-formed ISO9660 volume."""


# ------------------------------------------------------------------ optional CHD via libchdr

class _ChdHeader(ctypes.Structure):
    _fields_ = [
        ("length", ctypes.c_uint32),
        ("version", ctypes.c_uint32),
        ("flags", ctypes.c_uint32),
        ("compression", ctypes.c_uint32 * 4),
        ("hunkbytes", ctypes.c_uint32),
        ("totalhunks", ctypes.c_uint32),
        ("logicalbytes", ctypes.c_uint64),
    ]


_chd_lock = threading.Lock()
_chd_lib = None


def is_chd(path: str) -> bool:
    try:
        with open(path, "rb") as handle:
            return handle.read(len(CHD_MAGIC)) == CHD_MAGIC
    except OSError:
        return False


def _chd_tag(text: str) -> int:
    return int.from_bytes(text.encode("ascii"), "big")


def _load_libchdr() -> ctypes.CDLL:
    global _chd_lib
    with _chd_lock:
        if _chd_lib is not None:
            return _chd_lib
        candidates = []
        env_path = os.environ.get("PS2_LIBCHDR") or os.environ.get("NEST_LIBCHDR")
        if env_path:
            candidates.append(env_path)
        found = ctypes.util.find_library("chdr")
        if found:
            candidates.append(found)
        if sys.platform == "win32":
            candidates.append("chdr.dll")
        elif sys.platform == "darwin":
            candidates.append("libchdr.dylib")
        else:
            candidates.extend(["libchdr.so", "libchdr.so.0"])
        last_err = None
        for cand in candidates:
            try:
                lib = ctypes.CDLL(cand)
                lib.chd_open.argtypes = [ctypes.c_char_p, ctypes.c_int, ctypes.c_void_p, ctypes.POINTER(ctypes.c_void_p)]
                lib.chd_close.argtypes = [ctypes.c_void_p]
                lib.chd_close.restype = None
                lib.chd_get_header.argtypes = [ctypes.c_void_p]
                lib.chd_get_header.restype = ctypes.POINTER(_ChdHeader)
                lib.chd_read.argtypes = [ctypes.c_void_p, ctypes.c_uint32, ctypes.c_void_p]
                lib.chd_get_metadata.argtypes = [
                    ctypes.c_void_p, ctypes.c_uint32, ctypes.c_uint32, ctypes.c_void_p,
                    ctypes.c_uint32, ctypes.POINTER(ctypes.c_uint32), ctypes.c_void_p, ctypes.c_void_p,
                ]
                lib.chd_error_string.argtypes = [ctypes.c_int]
                lib.chd_error_string.restype = ctypes.c_char_p
                _chd_lib = lib
                return lib
            except OSError as exc:
                last_err = exc
        raise ChdError("libchdr is not installed (install libchdr or set NEST_LIBCHDR to read .chd files)%s"
                       % (f": {last_err}" if last_err else ""))


class ChdStream(io.RawIOBase):
    """Read-only stream of a CHD image's DVD bytes or first CD data track."""

    def __init__(self, path: str) -> None:
        super().__init__()
        self._lib = _load_libchdr()
        self._chd = ctypes.c_void_p()
        err = self._lib.chd_open(os.fsencode(path), CHD_OPEN_READ, None, ctypes.byref(self._chd))
        if err:
            raise ChdError(self._err_text(err))
        hdr = self._lib.chd_get_header(self._chd).contents
        self._hunk_bytes = int(hdr.hunkbytes)
        self._logical_bytes = int(hdr.logicalbytes)
        self._hunk_buf = ctypes.create_string_buffer(self._hunk_bytes)
        self._cached_hunk = -1
        self._pos = 0
        self._cd_sector = None
        self._cd_frames = 0
        self._detect_cd()

    def _err_text(self, code: int) -> str:
        raw = self._lib.chd_error_string(code)
        return raw.decode("utf-8", "replace") if raw else f"chd error {code}"

    def _detect_cd(self) -> None:
        buf = ctypes.create_string_buffer(256)
        out_len = ctypes.c_uint32()
        for tag in ("CHT2", "CHTR"):
            err = self._lib.chd_get_metadata(self._chd, _chd_tag(tag), 0, buf, 256, ctypes.byref(out_len), None, None)
            if err == 0 and out_len.value > 0:
                text = buf.raw[:out_len.value].decode("ascii", "replace")
                m_type = re.search(r"TYPE:([A-Z0-9_]+)", text)
                m_frames = re.search(r"FRAMES:(\d+)", text)
                if m_type and m_type.group(1) in CHD_SECTORS:
                    self._cd_sector = CHD_SECTORS[m_type.group(1)]
                    self._cd_frames = int(m_frames.group(1)) if m_frames else (self._logical_bytes // CHD_FRAME)
                    return

    def _read_hunk(self, index: int) -> bytes:
        if index != self._cached_hunk:
            err = self._lib.chd_read(self._chd, index, self._hunk_buf)
            if err:
                raise ChdError(self._err_text(err))
            self._cached_hunk = index
        return self._hunk_buf.raw

    def readable(self) -> bool:
        return True

    def seekable(self) -> bool:
        return True

    def tell(self) -> int:
        return self._pos

    @property
    def _size(self) -> int:
        return self._cd_frames * self._cd_sector if self._cd_sector else self._logical_bytes

    def seek(self, offset: int, whence: int = os.SEEK_SET) -> int:
        if whence == os.SEEK_SET:
            self._pos = offset
        elif whence == os.SEEK_CUR:
            self._pos += offset
        elif whence == os.SEEK_END:
            self._pos = self._size + offset
        else:
            raise ValueError(f"Invalid whence: {whence}")
        return self._pos

    def read(self, size: int = -1) -> bytes:
        end = self._size
        if size is None or size < 0:
            size = end - self._pos
        size = max(0, min(size, end - self._pos))
        if size == 0:
            return b""
        out = bytearray()
        if self._cd_sector is None:
            while size > 0:
                hunk_idx, off = divmod(self._pos, self._hunk_bytes)
                hunk = self._read_hunk(hunk_idx)
                take = min(size, self._hunk_bytes - off)
                out += hunk[off:off + take]
                self._pos += take
                size -= take
        else:
            sec = self._cd_sector
            while size > 0:
                frame_idx, within = divmod(self._pos, sec)
                take = min(size, sec - within)
                byte_off = frame_idx * CHD_FRAME + within
                hunk_idx, hoff = divmod(byte_off, self._hunk_bytes)
                hunk = self._read_hunk(hunk_idx)
                step = min(take, self._hunk_bytes - hoff)
                out += hunk[hoff:hoff + step]
                self._pos += step
                size -= step
        return bytes(out)

    def readinto(self, buffer) -> int:
        data = self.read(len(buffer))
        buffer[:len(data)] = data
        return len(data)

    def close(self) -> None:
        if getattr(self, "_chd", None):
            self._lib.chd_close(self._chd)
            self._chd = None
        super().close()


# ------------------------------------------------------------------ raw CD & CUE reader

def cue_data_file(cue_path: str) -> str:
    """Return the first data FILE referenced by a .cue sheet."""
    with open(cue_path, "r", encoding="latin-1") as cue:
        for line in cue:
            line = line.strip()
            if line.upper().startswith("FILE "):
                m = re.match(r'FILE\s+"([^"]+)"', line, re.IGNORECASE)
                name = m.group(1) if m else shlex.split(line[5:])[0]
                return os.path.join(os.path.dirname(cue_path), name)
    raise DiscImageError(f"{cue_path} names no FILE")


def raw_data_offset(stream: BinaryIO) -> int | None:
    """Return the user-data offset (16 or 24) for 2352-byte raw CD sectors, or None for 2048-byte ISO."""
    stream.seek(16 * RAW_SIZE)
    head = stream.read(16)
    if len(head) != 16 or head[:12] != SYNC:
        stream.seek(0)
        if stream.read(12) != SYNC:
            return None
        stream.seek(0)
        head = stream.read(16)
    mode = head[15]
    if mode == 1:
        return 16
    if mode == 2:
        return 24
    raise DiscImageError(f"Unsupported raw CD sector mode {mode}")


class RawSectorStream(io.RawIOBase):
    """Read-only view of 2048-byte logical sectors inside a 2352-byte raw CD image."""

    def __init__(self, raw: BinaryIO, data_offset: int) -> None:
        super().__init__()
        self._raw = raw
        self._data_offset = data_offset
        self._raw.seek(0, os.SEEK_END)
        self._sectors = self._raw.tell() // RAW_SIZE
        self._pos = 0

    def readable(self) -> bool:
        return True

    def seekable(self) -> bool:
        return True

    def tell(self) -> int:
        return self._pos

    def seek(self, offset: int, whence: int = os.SEEK_SET) -> int:
        if whence == os.SEEK_SET:
            self._pos = offset
        elif whence == os.SEEK_CUR:
            self._pos += offset
        elif whence == os.SEEK_END:
            self._pos = self._sectors * SECTOR_SIZE + offset
        else:
            raise ValueError(f"Invalid whence: {whence}")
        return self._pos

    def read(self, size: int = -1) -> bytes:
        end = self._sectors * SECTOR_SIZE
        if size is None or size < 0:
            size = end - self._pos
        size = max(0, min(size, end - self._pos))
        out = bytearray()
        while size > 0:
            lsn, within = divmod(self._pos, SECTOR_SIZE)
            take = min(size, SECTOR_SIZE - within)
            self._raw.seek(lsn * RAW_SIZE + self._data_offset + within)
            chunk = self._raw.read(take)
            if len(chunk) != take:
                break
            out += chunk
            self._pos += take
            size -= take
        return bytes(out)

    def readinto(self, buffer) -> int:
        data = self.read(len(buffer))
        buffer[:len(data)] = data
        return len(data)

    def close(self) -> None:
        self._raw.close()
        super().close()


def open_image(path: str) -> BinaryIO:
    """Open an .iso, raw .bin, .cue, or .chd as a stream of 2048-byte sectors."""
    path = os.fspath(path)
    if path.lower().endswith(".cue"):
        path = cue_data_file(path)
    raw = ChdStream(path) if is_chd(path) else open(path, "rb")
    try:
        offset = raw_data_offset(raw)
    except Exception:
        raw.close()
        raise
    raw.seek(0)
    if offset is None:
        return raw
    return RawSectorStream(raw, offset)


# ------------------------------------------------------------------ ISO9660 reader

def _both_endian32(buf: bytes, off: int) -> int:
    little = struct.unpack_from("<I", buf, off)[0]
    big = struct.unpack_from(">I", buf, off + 4)[0]
    if little != big:
        raise IsoError(f"both-endian32 mismatch at {off}: {little} != {big}")
    return little


def _both_endian16(buf: bytes, off: int) -> int:
    little = struct.unpack_from("<H", buf, off)[0]
    big = struct.unpack_from(">H", buf, off + 2)[0]
    if little != big:
        raise IsoError(f"both-endian16 mismatch at {off}: {little} != {big}")
    return little


@dataclasses.dataclass(frozen=True)
class DirectoryRecord:
    name: str
    lba: int
    size: int
    flags: int
    parent_path: str = ""

    @property
    def is_dir(self) -> bool:
        return bool(self.flags & FLAG_DIRECTORY)

    @property
    def offset(self) -> int:
        return self.lba * SECTOR_SIZE


def _parse_identifier(raw: bytes, flags: int) -> str:
    if len(raw) == 1 and raw[0] in (0, 1):
        return "." if raw[0] == 0 else ".."
    name = raw.decode("ascii", errors="replace")
    if not (flags & FLAG_DIRECTORY):
        head, sep, _ = name.partition(";")
        if sep:
            name = head
        if name.endswith("."):
            name = name[:-1]
    return name


class Iso9660:
    """Minimal read-only ISO9660 reader (ECMA-119)."""

    def __init__(self, stream: BinaryIO, owns_stream: bool = False) -> None:
        self._stream = stream
        self._owns_stream = owns_stream
        self.volume_identifier = ""
        self._root: DirectoryRecord | None = None
        self._read_descriptors()

    def close(self) -> None:
        if self._owns_stream:
            self._stream.close()

    def __enter__(self) -> "Iso9660":
        return self

    def __exit__(self, *exc) -> None:
        self.close()

    def read_sectors(self, lba: int, count: int = 1) -> bytes:
        self._stream.seek(lba * SECTOR_SIZE)
        want = count * SECTOR_SIZE
        data = self._stream.read(want)
        if len(data) != want:
            raise IsoError(f"short read of {count} sector(s) at LBA {lba}")
        return data

    def _read_descriptors(self) -> None:
        lba = SYSTEM_AREA_SECTORS
        seen_primary = False
        while True:
            sector = self.read_sectors(lba)
            vd_type = sector[0]
            if sector[1:6] != b"CD001":
                raise IsoError(f"missing CD001 signature at LBA {lba}")
            if vd_type == VD_TERMINATOR:
                break
            if vd_type == VD_PRIMARY and not seen_primary:
                self.volume_identifier = sector[40:72].decode("ascii", "replace").rstrip()
                block_size = _both_endian16(sector, 128)
                if block_size != SECTOR_SIZE:
                    raise IsoError(f"unsupported logical block size {block_size}")
                self._root = self._parse_record(sector[156:190], 0, "")[0]
                seen_primary = True
            lba += 1
            if lba > SYSTEM_AREA_SECTORS + 64:
                raise IsoError("no volume descriptor terminator found")
        if not seen_primary:
            raise IsoError("image has no primary volume descriptor")

    def _parse_record(self, buf: bytes, off: int, parent_path: str):
        length = buf[off]
        if length == 0:
            return None, 0
        lba = _both_endian32(buf, off + 2)
        size = _both_endian32(buf, off + 10)
        flags = buf[off + 25]
        name_len = buf[off + 32]
        raw_name = buf[off + 33:off + 33 + name_len]
        return DirectoryRecord(
            name=_parse_identifier(raw_name, flags),
            lba=lba,
            size=size,
            flags=flags,
            parent_path=parent_path,
        ), length

    def list_dir(self, directory: DirectoryRecord) -> list[DirectoryRecord]:
        if not directory.is_dir:
            raise IsoError(f"{directory.name!r} is not a directory")
        sector_count = (directory.size + SECTOR_SIZE - 1) // SECTOR_SIZE
        data = self.read_sectors(directory.lba, sector_count)
        parent = directory.name if directory.name not in (".", "") else ""
        entries = []
        off = 0
        while off < directory.size:
            if data[off] == 0:
                off = (off // SECTOR_SIZE + 1) * SECTOR_SIZE
                continue
            rec, consumed = self._parse_record(data, off, parent)
            off += consumed
            if rec is None or rec.name in (".", ".."):
                continue
            entries.append(rec)
        return entries

    def find(self, path: str) -> DirectoryRecord:
        assert self._root is not None
        current = self._root
        for part in path.strip("/").split("/"):
            if not part:
                continue
            for entry in self.list_dir(current):
                if entry.name.lower() == part.lower():
                    current = entry
                    break
            else:
                raise FileNotFoundError(path)
        return current

    def read_file(self, record: DirectoryRecord) -> bytes:
        if record.is_dir:
            raise IsoError(f"{record.name!r} is a directory")
        self._stream.seek(record.offset)
        return self._stream.read(record.size)


# ------------------------------------------------------------------ PSP PARAM.SFO helper

def parse_psp_param_sfo(data: bytes) -> dict[str, str]:
    """Extract string entries (such as DISC_ID, TITLE) from a PSP PARAM.SFO blob."""
    if len(data) < 20 or data[:4] != b"\x00PSF":
        return {}
    key_off, data_off, count = struct.unpack_from("<III", data, 8)
    result = {}
    for i in range(min(count, 256)):
        pos = 20 + i * 16
        if pos + 16 > len(data):
            break
        k_rel, fmt, d_len, _d_max, d_rel = struct.unpack_from("<HHIII", data, pos)
        k_start = key_off + k_rel
        k_end = data.find(b"\x00", k_start)
        if k_end < 0:
            continue
        key = data[k_start:k_end].decode("ascii", "replace")
        if fmt in (0x0204, 0x0004):  # UTF-8 string
            v_start = data_off + d_rel
            raw = data[v_start:v_start + d_len].rstrip(b"\x00")
            result[key] = raw.decode("utf-8", "replace")
    return result


# ------------------------------------------------------------------ disc inspection & verification

def normalize_disc_id(raw: str) -> str:
    """Normalize serials like SLUS_200.14 or SLUS-20014 to SLUS20014 for fuzzy matching."""
    return re.sub(r"[^A-Z0-9]", "", (raw or "").upper())


def inspect_disc(path: str) -> dict:
    """Inspect any PS1, PS2, or PSP disc image and return its detected platform and boot/disc ID."""
    out = {"path": path, "platform": None, "boot": None, "region": None, "title": None, "size": None}
    out["size"] = os.stat(path).st_size
    with open_image(path) as stream, Iso9660(stream) as iso:
        # 1) Try PSP UMD (PSP_GAME/PARAM.SFO)
        try:
            sfo = parse_psp_param_sfo(iso.read_file(iso.find("PSP_GAME/PARAM.SFO")))
            disc_id = sfo.get("DISC_ID", "").strip()
            if disc_id:
                formatted = disc_id[:4] + "-" + disc_id[4:] if "-" not in disc_id and len(disc_id) > 4 else disc_id
                out.update(platform="PSP", boot=formatted, region=REGIONS.get(disc_id[:4].upper()),
                           title=sfo.get("TITLE"))
                return out
        except FileNotFoundError:
            pass

        # 2) Try PS2 / PS1 SYSTEM.CNF
        try:
            cnf = iso.read_file(iso.find("SYSTEM.CNF")).decode("ascii", "replace")
        except FileNotFoundError:
            return out

        m2 = re.search(r"^\s*BOOT2\s*=\s*cdrom0:[\\/]*([^;\s]+)", cnf, re.IGNORECASE | re.MULTILINE)
        if m2:
            boot = m2.group(1)
            out.update(platform="PS2", boot=boot, region=REGIONS.get(boot[:4].upper()))
            return out

        m1 = re.search(r"^\s*BOOT\s*=\s*cdrom:[\\/]*([^;\s]+)", cnf, re.IGNORECASE | re.MULTILINE)
        if m1:
            boot = m1.group(1)
            out.update(platform="PS1", boot=boot, region=REGIONS.get(boot[:4].upper()))
            return out
    return out


def check_disc(path: str | None, platform: str, executable: str | None,
               expected_sha256: str | None = None, alt_executables: list[str] | None = None) -> dict:
    """Verify a disc image against a title's expected platform, boot ID, and optional ELF SHA-256."""
    info = {
        "path": path,
        "status": "missing",
        "size": None,
        "boot": None,
        "region": None,
        "sha256": None,
        "message": "Choose your disc image (.iso, .chd, or a .cue with its .bin).",
    }
    if not path:
        info["path"] = None
        return info
    try:
        info["size"] = os.stat(path).st_size
    except OSError:
        return dict(info, status="not_found", message="There's no file at that path.")

    allowed = [normalize_disc_id(x) for x in ([executable] if executable else []) + list(alt_executables or []) if x]

    try:
        with open_image(path) as stream, Iso9660(stream) as iso:
            if platform == "PSP":
                try:
                    sfo = parse_psp_param_sfo(iso.read_file(iso.find("PSP_GAME/PARAM.SFO")))
                except FileNotFoundError:
                    return dict(info, status="wrong_disc",
                                message="This isn't a PSP UMD image (missing PSP_GAME/PARAM.SFO).")
                disc_id = sfo.get("DISC_ID", "").strip()
                if not disc_id:
                    return dict(info, status="wrong_disc", message="PSP PARAM.SFO has no DISC_ID.")
                boot = disc_id[:4] + "-" + disc_id[4:] if "-" not in disc_id and len(disc_id) > 4 else disc_id
                info.update(boot=boot, region=REGIONS.get(disc_id[:4].upper()))
                if allowed and normalize_disc_id(boot) not in allowed:
                    return dict(info, status="wrong_disc",
                                message=f"This is another PSP game ({boot}). Expected {executable}.")
                return dict(info, status="verified",
                            message=f"Verified: {boot}" + (f" ({info['region']})." if info["region"] else "."))

            try:
                cnf = iso.read_file(iso.find("SYSTEM.CNF")).decode("ascii", "replace")
            except FileNotFoundError:
                return dict(info, status="wrong_disc",
                            message=f"This isn't a {platform} disc: it has no SYSTEM.CNF.")

            if platform == "PS2":
                found = re.search(r"^\s*BOOT2\s*=\s*cdrom0:[\\/]*([^;\s]+)", cnf, re.IGNORECASE | re.MULTILINE)
                if not found:
                    return dict(info, status="wrong_disc",
                                message="This isn't a PlayStation 2 game disc (no BOOT2 line).")
            else:
                found = re.search(r"^\s*BOOT\s*=\s*cdrom:[\\/]*([^;\s]+)", cnf, re.IGNORECASE | re.MULTILINE)
                if not found:
                    return dict(info, status="wrong_disc",
                                message="This isn't a PlayStation 1 game disc (no BOOT line).")

            boot = found.group(1)
            info.update(boot=boot, region=REGIONS.get(boot[:4].upper()))
            if allowed and normalize_disc_id(boot) not in allowed:
                return dict(info, status="wrong_disc",
                            message=f"This is another game's disc ({boot}). Expected {executable}.")
            if expected_sha256:
                try:
                    elf_data = iso.read_file(iso.find(boot))
                except FileNotFoundError:
                    return dict(info, status="wrong_disc",
                                message=f"This disc names {boot} in SYSTEM.CNF, but the file is missing.")
                digest = hashlib.sha256(elf_data).hexdigest()
                info["sha256"] = digest
                if digest.lower() != expected_sha256.lower():
                    return dict(info, status="bad_hash",
                                message=f"This {boot} image's checksum doesn't match (bad dump or unsupported revision; "
                                        f"got {digest[:12]}...).")
    except ChdError as exc:
        return dict(info, status="unreadable", message=f"This CHD can't be read: {exc}")
    except Exception:
        return dict(info, status="unreadable", message="This file isn't a disc image the launcher can read.")

    return dict(info, status="verified",
                message=f"Verified: {boot}" + (f" ({info['region']})." if info["region"] else "."))
