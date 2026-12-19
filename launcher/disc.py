"""Self-contained disc image reader and verifier for PS1, PS2, and PSP dumps.

Supports plain .iso (2048-byte sectors), raw CD .bin (2352-byte Mode 1 / Mode 2
sectors), .cue sheets pointing to them, and compressed .chd images (v3/v4/v5,
DVD and CD, zlib/lzma/zstd/huff/flac/cdzl/cdlz/cdzs/cdfl) using Python's
standard library (with optional libchdr acceleration when installed).
"""

from __future__ import annotations

import binascii
from collections import OrderedDict
import ctypes
import ctypes.util
import dataclasses
import hashlib
import io
import lzma
import os
import re
import shlex
import struct
import sys
import threading
import zlib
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


# ------------------------------------------------------------------ CHD reader (pure Python + optional libchdr)

_CHD_V3_HDR = 120
_CHD_V4_HDR = 108
_CHD_V5_HDR = 124
_CHD_MAX_HUNK = 65536 * 256
_CHD_END_COOKIE = b"EndOfListCookie "

_V34_COMPRESSED = 1
_V34_UNCOMPRESSED = 2
_V34_MINI = 3
_V34_SELF = 4
_V34_PARENT = 5

_V5_COMP_0 = 0
_V5_COMP_1 = 1
_V5_COMP_2 = 2
_V5_COMP_3 = 3
_V5_NONE = 4
_V5_SELF = 5
_V5_PARENT = 6
_V5_RLE_SMALL = 7
_V5_RLE_LARGE = 8
_V5_SELF_0 = 9
_V5_SELF_1 = 10
_V5_PARENT_SELF = 11
_V5_PARENT_0 = 12
_V5_PARENT_1 = 13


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
_chd_lib_checked = False
_zstd_lock = threading.Lock()
_zstd_fn = None
_zstd_checked = False


def is_chd(path: str) -> bool:
    try:
        with open(path, "rb") as handle:
            return handle.read(len(CHD_MAGIC)) == CHD_MAGIC
    except OSError:
        return False


def _chd_tag(text: str) -> int:
    return int.from_bytes(text.encode("ascii"), "big")


def _try_load_libchdr() -> ctypes.CDLL | None:
    global _chd_lib, _chd_lib_checked
    with _chd_lock:
        if _chd_lib_checked:
            return _chd_lib
        _chd_lib_checked = True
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
            except OSError:
                continue
        return None


def _decompress_zstd(src: bytes, destlen: int) -> bytes:
    """Decompress a Zstandard frame using Python 3.14+ stdlib compression.zstd, libzstd, or zstandard."""
    global _zstd_fn, _zstd_checked
    with _zstd_lock:
        if not _zstd_checked:
            _zstd_checked = True
            # 1) Python 3.14+ stdlib compression.zstd
            try:
                from compression import zstd as _stdlib_zstd  # type: ignore[import-not-found]
                _zstd_fn = lambda data, _n: _stdlib_zstd.decompress(data)
            except Exception:
                pass
            # 2) System libzstd via ctypes (Linux/macOS/Windows)
            if _zstd_fn is None:
                cands = []
                found = ctypes.util.find_library("zstd")
                if found:
                    cands.append(found)
                if sys.platform == "win32":
                    cands.extend(["libzstd.dll", "zstd.dll"])
                elif sys.platform == "darwin":
                    cands.append("libzstd.dylib")
                else:
                    cands.extend(["libzstd.so.1", "libzstd.so"])
                for cand in cands:
                    try:
                        lib = ctypes.CDLL(cand)
                        lib.ZSTD_decompress.argtypes = [ctypes.c_void_p, ctypes.c_size_t, ctypes.c_void_p, ctypes.c_size_t]
                        lib.ZSTD_decompress.restype = ctypes.c_size_t
                        lib.ZSTD_isError.argtypes = [ctypes.c_size_t]
                        lib.ZSTD_isError.restype = ctypes.c_uint

                        def _ctypes_zstd(data: bytes, n: int, _lib=lib) -> bytes:
                            out = ctypes.create_string_buffer(n)
                            rc = _lib.ZSTD_decompress(out, n, data, len(data))
                            if _lib.ZSTD_isError(rc):
                                raise ChdError("zstd decompression failed")
                            return out.raw[:rc]

                        _zstd_fn = _ctypes_zstd
                        break
                    except OSError:
                        continue
            # 3) Optional python-zstandard package
            if _zstd_fn is None:
                try:
                    import zstandard as _zpkg  # type: ignore[import-not-found]
                    _dec = _zpkg.ZstdDecompressor()
                    _zstd_fn = lambda data, n, _d=_dec: _d.decompress(data, max_output_size=n)
                except Exception:
                    pass
    if _zstd_fn is None:
        raise ChdError("Zstandard CHD codec requires Python 3.14+ or libzstd installed.")
    out = _zstd_fn(src, destlen)
    if len(out) != destlen:
        raise ChdError(f"zstd hunk length mismatch ({len(out)} != {destlen})")
    return out


def _decompress_zlib(src: bytes, destlen: int) -> bytes:
    try:
        out = zlib.decompress(src, -15)
    except zlib.error as exc:
        raise ChdError(f"zlib decompression failed: {exc}") from exc
    if len(out) != destlen:
        raise ChdError(f"zlib hunk length mismatch ({len(out)} != {destlen})")
    return out


def _decompress_lzma(src: bytes, destlen: int) -> bytes:
    try:
        dec = lzma.LZMADecompressor(
            format=lzma.FORMAT_RAW,
            filters=[{
                "id": lzma.FILTER_LZMA1,
                "lc": 3,
                "lp": 0,
                "pb": 2,
                "dict_size": max(4096, destlen),
            }],
        )
        out = dec.decompress(src, max_length=destlen)
    except lzma.LZMAError as exc:
        raise ChdError(f"lzma decompression failed: {exc}") from exc
    if len(out) != destlen:
        raise ChdError(f"lzma hunk length mismatch ({len(out)} != {destlen})")
    return out


class _BitReader:
    """MSB-first bitstream matching libchdr_bitstream.c."""

    __slots__ = ("data", "length", "pos", "buf", "bits")

    def __init__(self, data: bytes) -> None:
        self.data = data
        self.length = len(data)
        self.pos = 0
        self.buf = 0
        self.bits = 0

    def peek(self, n: int) -> int:
        if n == 0:
            return 0
        while self.bits < n:
            b = self.data[self.pos] if self.pos < self.length else 0
            self.pos += 1
            self.buf = (self.buf << 8) | b
            self.bits += 8
        return (self.buf >> (self.bits - n)) & ((1 << n) - 1)

    def remove(self, n: int) -> None:
        self.bits -= n
        if self.bits > 0:
            self.buf &= (1 << self.bits) - 1
        else:
            self.buf = 0

    def read(self, n: int) -> int:
        if n == 0:
            return 0
        val = self.peek(n)
        self.remove(n)
        return val

    def read_signed(self, n: int) -> int:
        val = self.read(n)
        if n > 0 and (val & (1 << (n - 1))):
            val -= 1 << n
        return val

    def read_unary(self) -> int:
        count = 0
        while True:
            if self.bits == 0:
                if self.pos >= self.length:
                    raise ChdError("truncated FLAC unary code")
                self.buf = self.data[self.pos]
                self.pos += 1
                self.bits = 8
            if self.buf == 0:
                count += self.bits
                self.bits = 0
                continue
            # Count leading zero bits inside the remaining `self.bits` of `self.buf`
            lead = self.bits - self.buf.bit_length()
            count += lead
            self.bits -= lead + 1
            if self.bits > 0:
                self.buf &= (1 << self.bits) - 1
            else:
                self.buf = 0
            return count

    def align_byte(self) -> None:
        rem = self.bits & 7
        if rem:
            self.remove(rem)

    def overflow(self) -> bool:
        return (self.pos - (self.bits // 8)) > self.length


def _build_huffman_lookup(lengths: list[int], maxbits: int) -> list[int]:
    """Build libchdr canonical Huffman lookup table (code << 5 | numbits)."""
    bithisto = [0] * 33
    for nb in lengths:
        if nb > maxbits:
            raise ChdError("invalid Huffman code length")
        bithisto[nb] += 1

    curstart = 0
    for codelen in range(32, 0, -1):
        nextstart = (curstart + bithisto[codelen]) >> 1
        if codelen != 1 and nextstart * 2 != (curstart + bithisto[codelen]):
            raise ChdError("inconsistent Huffman tree")
        bithisto[codelen] = curstart
        curstart = nextstart

    table_size = 1 << maxbits
    lookup = [0] * table_size
    for code, nb in enumerate(lengths):
        if nb > 0:
            bits_val = bithisto[nb]
            bithisto[nb] = bits_val + 1
            entry = (code << 5) | (nb & 0x1F)
            shift = maxbits - nb
            start = bits_val << shift
            end = (bits_val + 1) << shift
            if start < 0 or end > table_size or end <= start:
                raise ChdError("Huffman lookup table overflow")
            lookup[start:end] = [entry] * (end - start)
    return lookup


def _huff_import_tree_rle(numcodes: int, maxbits: int, br: _BitReader) -> list[int]:
    numbits = 5 if maxbits >= 16 else (4 if maxbits >= 8 else 3)
    lengths: list[int] = []
    while len(lengths) < numcodes:
        nb = br.read(numbits)
        if nb != 1:
            lengths.append(nb)
        else:
            nb = br.read(numbits)
            if nb == 1:
                lengths.append(1)
            else:
                rep = br.read(numbits) + 3
                if len(lengths) + rep > numcodes:
                    raise ChdError("corrupt RLE Huffman tree")
                lengths.extend([nb] * rep)
    if br.overflow():
        raise ChdError("truncated RLE Huffman tree")
    return _build_huffman_lookup(lengths, maxbits)


def _huff_import_tree_huffman(numcodes: int, maxbits: int, br: _BitReader) -> list[int]:
    small_lens = [0] * 24
    small_lens[0] = br.read(3)
    start = br.read(3) + 1
    count = 0
    for idx in range(1, 24):
        if idx < start or count == 7:
            small_lens[idx] = 0
        else:
            count = br.read(3)
            small_lens[idx] = 0 if count == 7 else count
    small_lookup = _build_huffman_lookup(small_lens, 6)

    rlefullbits = 0
    temp = numcodes - 9
    while temp != 0:
        temp >>= 1
        rlefullbits += 1

    lengths: list[int] = []
    last = 0
    while len(lengths) < numcodes:
        ent = small_lookup[br.peek(6)]
        br.remove(ent & 0x1F)
        val = ent >> 5
        if val != 0:
            last = val - 1
            lengths.append(last)
        else:
            rep = br.read(3) + 2
            if rep == 9:
                rep += br.read(rlefullbits)
            take = min(rep, numcodes - len(lengths))
            lengths.extend([last] * take)
    if len(lengths) != numcodes or br.overflow():
        raise ChdError("corrupt Huffman tree")
    return _build_huffman_lookup(lengths, maxbits)


def _decompress_huff(src: bytes, destlen: int) -> bytes:
    br = _BitReader(src)
    lookup = _huff_import_tree_huffman(256, 16, br)
    out = bytearray(destlen)
    peek = br.peek
    remove = br.remove
    for i in range(destlen):
        ent = lookup[peek(16)]
        remove(ent & 0x1F)
        out[i] = ent >> 5
    if br.overflow():
        raise ChdError("truncated huff hunk")
    return bytes(out)


def _flac_read_utf8(br: _BitReader) -> int:
    b0 = br.read(8)
    if b0 < 0x80:
        return b0
    if (b0 & 0xE0) == 0xC0:
        n, val = 1, b0 & 0x1F
    elif (b0 & 0xF0) == 0xE0:
        n, val = 2, b0 & 0x0F
    elif (b0 & 0xF8) == 0xF0:
        n, val = 3, b0 & 0x07
    elif (b0 & 0xFC) == 0xF8:
        n, val = 4, b0 & 0x03
    elif (b0 & 0xFE) == 0xFC:
        n, val = 5, b0 & 0x01
    elif b0 == 0xFE:
        n, val = 6, 0
    else:
        raise ChdError("invalid FLAC UTF-8 frame number")
    for _ in range(n):
        val = (val << 6) | (br.read(8) & 0x3F)
    return val


def _flac_decode_residual(br: _BitReader, blocksize: int, order: int, out: list[int]) -> None:
    method = br.read(2)
    if method not in (0, 1):
        raise ChdError(f"unsupported FLAC residual coding method {method}")
    param_bits = 4 if method == 0 else 5
    esc_param = (1 << param_bits) - 1
    porder = br.read(4)
    nparts = 1 << porder
    part_samples = blocksize >> porder
    for p in range(nparts):
        n = (part_samples - order) if p == 0 else part_samples
        param = br.read(param_bits)
        if param == esc_param:
            raw_bits = br.read(5)
            if raw_bits == 0:
                out.extend([0] * n)
            else:
                for _ in range(n):
                    out.append(br.read_signed(raw_bits))
        else:
            for _ in range(n):
                q = br.read_unary()
                r = br.read(param) if param else 0
                u = (q << param) | r
                out.append((u >> 1) ^ -(u & 1))


def _flac_decode_subframe(br: _BitReader, blocksize: int, bps: int) -> list[int]:
    if br.read(1) != 0:
        raise ChdError("invalid FLAC subframe pad bit")
    stype = br.read(6)
    wasted = 0
    if br.read(1):
        wasted = br.read_unary() + 1
    eff_bps = bps - wasted

    if stype == 0:  # CONSTANT
        val = br.read_signed(eff_bps)
        samples = [val] * blocksize
    elif stype == 1:  # VERBATIM
        samples = [br.read_signed(eff_bps) for _ in range(blocksize)]
    elif 8 <= stype <= 12:  # FIXED
        order = stype - 8
        samples = [br.read_signed(eff_bps) for _ in range(order)]
        _flac_decode_residual(br, blocksize, order, samples)
        if order == 1:
            for i in range(1, blocksize):
                samples[i] += samples[i - 1]
        elif order == 2:
            for i in range(2, blocksize):
                samples[i] += 2 * samples[i - 1] - samples[i - 2]
        elif order == 3:
            for i in range(3, blocksize):
                samples[i] += 3 * samples[i - 1] - 3 * samples[i - 2] + samples[i - 3]
        elif order == 4:
            for i in range(4, blocksize):
                samples[i] += 4 * samples[i - 1] - 6 * samples[i - 2] + 4 * samples[i - 3] - samples[i - 4]
    elif 32 <= stype <= 63:  # LPC
        order = (stype & 31) + 1
        samples = [br.read_signed(eff_bps) for _ in range(order)]
        qlp_prec = br.read(4) + 1
        if qlp_prec == 16:
            raise ChdError("invalid FLAC LPC precision")
        qlp_shift = br.read_signed(5)
        coeffs = [br.read_signed(qlp_prec) for _ in range(order)]
        _flac_decode_residual(br, blocksize, order, samples)
        if qlp_shift >= 0:
            for i in range(order, blocksize):
                acc = 0
                for j in range(order):
                    acc += coeffs[j] * samples[i - j - 1]
                samples[i] += acc >> qlp_shift
        else:
            lshift = -qlp_shift
            for i in range(order, blocksize):
                acc = 0
                for j in range(order):
                    acc += coeffs[j] * samples[i - j - 1]
                samples[i] += acc << lshift
    else:
        raise ChdError(f"unsupported FLAC subframe type {stype}")

    if wasted:
        samples = [s << wasted for s in samples]
    return samples


def _decode_flac_pcm16(src: bytes, total_pcm_frames: int, big_endian: bool) -> bytes:
    """Decode raw CHD FLAC frames into interleaved stereo 16-bit PCM bytes."""
    br = _BitReader(src)
    out = bytearray(total_pcm_frames * 4)
    fmt = ">hh" if big_endian else "<hh"
    pack_into = struct.pack_into
    done = 0

    while done < total_pcm_frames:
        sync = br.read(14)
        if sync != 0x3FFE:
            raise ChdError(f"bad FLAC frame sync 0x{sync:04x}")
        if br.read(1) != 0:
            raise ChdError("invalid FLAC frame reserved bit")
        _blocking = br.read(1)
        bs_code = br.read(4)
        sr_code = br.read(4)
        ch_code = br.read(4)
        ss_code = br.read(3)
        if br.read(1) != 0:
            raise ChdError("invalid FLAC frame reserved2 bit")

        _flac_read_utf8(br)

        if bs_code == 1:
            blocksize = 192
        elif 2 <= bs_code <= 5:
            blocksize = 576 << (bs_code - 2)
        elif bs_code == 6:
            blocksize = br.read(8) + 1
        elif bs_code == 7:
            blocksize = br.read(16) + 1
        elif 8 <= bs_code <= 15:
            blocksize = 256 << (bs_code - 8)
        else:
            raise ChdError("reserved FLAC blocksize")

        if sr_code == 12:
            br.read(8)
        elif sr_code in (13, 14):
            br.read(16)

        bps = {0: 16, 1: 8, 2: 12, 4: 16, 5: 20, 6: 24}.get(ss_code)
        if bps is None:
            raise ChdError(f"unsupported FLAC sample size code {ss_code}")
        br.read(8)  # header CRC-8

        if ch_code == 1:  # 2ch independent
            left = _flac_decode_subframe(br, blocksize, bps)
            right = _flac_decode_subframe(br, blocksize, bps)
        elif ch_code == 8:  # left-side
            left = _flac_decode_subframe(br, blocksize, bps)
            side = _flac_decode_subframe(br, blocksize, bps + 1)
            right = [l - s for l, s in zip(left, side)]
        elif ch_code == 9:  # right-side
            side = _flac_decode_subframe(br, blocksize, bps + 1)
            right = _flac_decode_subframe(br, blocksize, bps)
            left = [r + s for r, s in zip(right, side)]
        elif ch_code == 10:  # mid-side
            mid = _flac_decode_subframe(br, blocksize, bps)
            side = _flac_decode_subframe(br, blocksize, bps + 1)
            left = []
            right = []
            for m, s in zip(mid, side):
                m2 = (m << 1) | (s & 1)
                left.append((m2 + s) >> 1)
                right.append((m2 - s) >> 1)
        else:
            raise ChdError(f"unsupported FLAC channel assignment {ch_code}")

        br.align_byte()
        br.read(16)  # frame CRC-16

        take = min(blocksize, total_pcm_frames - done)
        for i in range(take):
            pack_into(fmt, out, (done + i) * 4, left[i], right[i])
        done += take

    return bytes(out)


def _decompress_flac(src: bytes, destlen: int) -> bytes:
    if not src or destlen % 4 != 0:
        raise ChdError("invalid CHD FLAC hunk")
    endian = src[0:1]
    if endian == b"L":
        big_endian = False
    elif endian == b"B":
        big_endian = True
    else:
        raise ChdError(f"invalid CHD FLAC endianness tag {endian!r}")
    return _decode_flac_pcm16(src[1:], destlen // 4, big_endian=big_endian)


def _decompress_cdfl(src: bytes, destlen: int) -> bytes:
    if destlen % CHD_FRAME != 0:
        raise ChdError(f"CDFL hunk size {destlen} is not a multiple of {CHD_FRAME}")
    frames = destlen // CHD_FRAME
    base = _decode_flac_pcm16(src, (frames * RAW_SIZE) // 4, big_endian=True)
    out = bytearray(destlen)
    for f in range(frames):
        dst_off = f * CHD_FRAME
        src_off = f * RAW_SIZE
        out[dst_off:dst_off + RAW_SIZE] = base[src_off:src_off + RAW_SIZE]
    return bytes(out)


def _decompress_cd(src: bytes, destlen: int, base_fn) -> bytes:
    """Decompress CDZL / CDLZ / CDZS hunks (reconstituting sync headers; subcode left zeroed)."""
    if destlen % CHD_FRAME != 0:
        raise ChdError(f"CD hunk size {destlen} is not a multiple of {CHD_FRAME}")
    frames = destlen // CHD_FRAME
    complen_bytes = 2 if destlen < 65536 else 3
    ecc_bytes = (frames + 7) // 8
    header_bytes = ecc_bytes + complen_bytes
    if len(src) < header_bytes:
        raise ChdError("truncated CD hunk header")
    complen_base = int.from_bytes(src[ecc_bytes:header_bytes], "big")
    if len(src) < header_bytes + complen_base:
        raise ChdError("truncated CD hunk payload")

    base = base_fn(src[header_bytes:header_bytes + complen_base], frames * RAW_SIZE)
    out = bytearray(destlen)
    for f in range(frames):
        dst_off = f * CHD_FRAME
        src_off = f * RAW_SIZE
        out[dst_off:dst_off + RAW_SIZE] = base[src_off:src_off + RAW_SIZE]
        if src[f >> 3] & (1 << (f & 7)):
            out[dst_off:dst_off + 12] = SYNC
    return bytes(out)


def _parse_cd_track_meta(meta_text: str, logical_bytes: int) -> tuple[int, int, int]:
    """Parse CHT2 / CHTR metadata string into (sector_bytes, first_frame, usable_frames)."""
    fields = dict(part.split(":", 1) for part in meta_text.split() if ":" in part)
    kind = fields.get("TYPE", "")
    if kind not in CHD_SECTORS:
        raise ChdError(f"first track is {kind or '?'}, not a readable data track")
    frames = int(fields.get("FRAMES", "0")) or (logical_bytes // CHD_FRAME)
    pregap = int(fields.get("PREGAP", "0"))
    first = pregap if fields.get("PGTYPE", "").startswith("V") else 0
    if frames <= first:
        raise ChdError("first track has no readable sectors")
    return CHD_SECTORS[kind], first, frames - first


class PureChdStream(io.RawIOBase):
    """Pure-Python read-only stream of a CHD v3/v4/v5 image's DVD bytes or first CD data track."""

    def __init__(self, path: str) -> None:
        super().__init__()
        self._fp = open(path, "rb")
        self._cache: OrderedDict[int, bytes] = OrderedDict()
        self._pos = 0
        self._cd_sector: int | None = None
        self._cd_first = 0
        self._cd_frames = 0
        try:
            self._fp.seek(0, os.SEEK_END)
            self._file_size = self._fp.tell()
            self._parse_header()
            self._read_map()
            self._detect_cd()
        except Exception:
            self.close()
            raise

    def _read_at(self, offset: int, size: int) -> bytes:
        if offset < 0 or size < 0 or offset + size > self._file_size:
            raise ChdError("read past end of CHD file")
        self._fp.seek(offset)
        data = self._fp.read(size)
        if len(data) != size:
            raise ChdError("unexpected EOF reading CHD file")
        return data

    def _parse_header(self) -> None:
        head = self._read_at(0, 16)
        if head[:8] != CHD_MAGIC:
            raise ChdError("not a CHD file")
        hdr_len, version = struct.unpack_from(">II", head, 8)
        self._version = version
        self._hdr_len = hdr_len

        if version == 3 and hdr_len == _CHD_V3_HDR:
            raw = self._read_at(0, hdr_len)
            flags, comp0, totalhunks, logicalbytes, metaoffset = struct.unpack_from(">IIIQQ", raw, 16)
            (hunkbytes,) = struct.unpack_from(">I", raw, 76)
            if flags & 1:
                raise ChdError("delta CHDs requiring a parent image are not supported")
            self._compressors = [comp0]
            self._hunk_bytes = hunkbytes
            self._total_hunks = totalhunks
            self._logical_bytes = logicalbytes
            self._meta_offset = metaoffset
            self._map_offset = hdr_len
            self._unit_bytes = CHD_FRAME
            self._compressed = comp0 != 0
        elif version == 4 and hdr_len == _CHD_V4_HDR:
            raw = self._read_at(0, hdr_len)
            flags, comp0, totalhunks, logicalbytes, metaoffset, hunkbytes = struct.unpack_from(">IIIQQI", raw, 16)
            if flags & 1:
                raise ChdError("delta CHDs requiring a parent image are not supported")
            self._compressors = [comp0]
            self._hunk_bytes = hunkbytes
            self._total_hunks = totalhunks
            self._logical_bytes = logicalbytes
            self._meta_offset = metaoffset
            self._map_offset = hdr_len
            self._unit_bytes = CHD_FRAME
            self._compressed = comp0 != 0
        elif version == 5 and hdr_len == _CHD_V5_HDR:
            raw = self._read_at(0, hdr_len)
            c0, c1, c2, c3, logicalbytes, mapoffset, metaoffset, hunkbytes, unitbytes = struct.unpack_from(
                ">IIIIQQQII", raw, 16
            )
            parent_sha1 = raw[104:124]
            if any(parent_sha1):
                raise ChdError("delta CHDs requiring a parent image are not supported")
            if hunkbytes == 0 or unitbytes == 0:
                raise ChdError("invalid CHD v5 hunk/unit size")
            self._compressors = [c0, c1, c2, c3]
            self._hunk_bytes = hunkbytes
            self._total_hunks = (logicalbytes + hunkbytes - 1) // hunkbytes
            self._logical_bytes = logicalbytes
            self._map_offset = mapoffset
            self._meta_offset = metaoffset
            self._unit_bytes = unitbytes
            self._compressed = c0 != 0
        else:
            raise ChdError(f"unsupported CHD version {version} (header length {hdr_len})")

        if self._hunk_bytes == 0 or self._hunk_bytes >= _CHD_MAX_HUNK or self._total_hunks == 0:
            raise ChdError("invalid CHD geometry")
        if self._total_hunks > self._file_size * 8:
            raise ChdError("corrupt CHD hunk count")

    def _read_map(self) -> None:
        if self._version < 5:
            raw = self._read_at(self._map_offset, self._total_hunks * 16)
            cookie = self._read_at(self._map_offset + self._total_hunks * 16, 16)
            if cookie != _CHD_END_COOKIE:
                raise ChdError("corrupt CHD v3/v4 map cookie")
            self._v34_map = raw
            self._v5_rawmap = None
            return

        self._v34_map = None
        if not self._compressed:
            self._v5_rawmap = self._read_at(self._map_offset, self._total_hunks * 4)
            return

        # Compressed CHD v5 map
        mhdr = self._read_at(self._map_offset, 16)
        mapbytes = struct.unpack_from(">I", mhdr, 0)[0]
        firstoffs = int.from_bytes(mhdr[4:10], "big")
        mapcrc = struct.unpack_from(">H", mhdr, 10)[0]
        lengthbits, selfbits, parentbits = mhdr[12], mhdr[13], mhdr[14]

        comp_map = self._read_at(self._map_offset + 16, mapbytes)
        br = _BitReader(comp_map)
        lookup = _huff_import_tree_rle(16, 8, br)

        hunkcount = self._total_hunks
        hunkbytes = self._hunk_bytes
        unitbytes = self._unit_bytes
        units_per_hunk = hunkbytes // unitbytes

        # Tight local bindings for fast map decoding even on 4.7 GB DVDs
        data = br.data
        dlen = br.length
        pos = br.pos
        buf = br.buf
        bits = br.bits

        ctypes_arr = bytearray(hunkcount)
        repcount = 0
        lastcomp = 0

        for i in range(hunkcount):
            if repcount > 0:
                ctypes_arr[i] = lastcomp
                repcount -= 1
                continue
            while bits < 8:
                b = data[pos] if pos < dlen else 0
                pos += 1
                buf = (buf << 8) | b
                bits += 8
            ent = lookup[(buf >> (bits - 8)) & 0xFF]
            nb = ent & 0x1F
            bits -= nb
            buf &= (1 << bits) - 1 if bits else 0
            val = ent >> 5
            if val == _V5_RLE_SMALL:
                ctypes_arr[i] = lastcomp
                while bits < 8:
                    b = data[pos] if pos < dlen else 0
                    pos += 1
                    buf = (buf << 8) | b
                    bits += 8
                ent2 = lookup[(buf >> (bits - 8)) & 0xFF]
                nb2 = ent2 & 0x1F
                bits -= nb2
                buf &= (1 << bits) - 1 if bits else 0
                repcount = 2 + (ent2 >> 5)
            elif val == _V5_RLE_LARGE:
                ctypes_arr[i] = lastcomp
                while bits < 8:
                    b = data[pos] if pos < dlen else 0
                    pos += 1
                    buf = (buf << 8) | b
                    bits += 8
                e1 = lookup[(buf >> (bits - 8)) & 0xFF]
                nb1 = e1 & 0x1F
                bits -= nb1
                buf &= (1 << bits) - 1 if bits else 0
                while bits < 8:
                    b = data[pos] if pos < dlen else 0
                    pos += 1
                    buf = (buf << 8) | b
                    bits += 8
                e2 = lookup[(buf >> (bits - 8)) & 0xFF]
                nb2 = e2 & 0x1F
                bits -= nb2
                buf &= (1 << bits) - 1 if bits else 0
                repcount = 18 + ((e1 >> 5) << 4) + (e2 >> 5)
            else:
                lastcomp = val
                ctypes_arr[i] = val

        rawmap = bytearray(hunkcount * 12)
        curoffset = firstoffs
        last_self = 0
        last_parent = 0
        lmask = (1 << lengthbits) - 1 if lengthbits else 0
        smask = (1 << selfbits) - 1 if selfbits else 0
        pmask = (1 << parentbits) - 1 if parentbits else 0

        for i in range(hunkcount):
            ct = ctypes_arr[i]
            offset = curoffset
            length = 0
            crc = 0
            if ct <= _V5_COMP_3:
                if lengthbits:
                    while bits < lengthbits:
                        b = data[pos] if pos < dlen else 0
                        pos += 1
                        buf = (buf << 8) | b
                        bits += 8
                    length = (buf >> (bits - lengthbits)) & lmask
                    bits -= lengthbits
                    buf &= (1 << bits) - 1 if bits else 0
                curoffset += length
                while bits < 16:
                    b = data[pos] if pos < dlen else 0
                    pos += 1
                    buf = (buf << 8) | b
                    bits += 8
                crc = (buf >> (bits - 16)) & 0xFFFF
                bits -= 16
                buf &= (1 << bits) - 1 if bits else 0
            elif ct == _V5_NONE:
                length = hunkbytes
                curoffset += length
                while bits < 16:
                    b = data[pos] if pos < dlen else 0
                    pos += 1
                    buf = (buf << 8) | b
                    bits += 8
                crc = (buf >> (bits - 16)) & 0xFFFF
                bits -= 16
                buf &= (1 << bits) - 1 if bits else 0
            elif ct == _V5_SELF:
                if selfbits:
                    while bits < selfbits:
                        b = data[pos] if pos < dlen else 0
                        pos += 1
                        buf = (buf << 8) | b
                        bits += 8
                    offset = (buf >> (bits - selfbits)) & smask
                    bits -= selfbits
                    buf &= (1 << bits) - 1 if bits else 0
                else:
                    offset = 0
                last_self = offset
            elif ct == _V5_PARENT:
                if parentbits:
                    while bits < parentbits:
                        b = data[pos] if pos < dlen else 0
                        pos += 1
                        buf = (buf << 8) | b
                        bits += 8
                    offset = (buf >> (bits - parentbits)) & pmask
                    bits -= parentbits
                    buf &= (1 << bits) - 1 if bits else 0
                else:
                    offset = 0
                last_parent = offset
            elif ct == _V5_SELF_0:
                ct = _V5_SELF
                offset = last_self
            elif ct == _V5_SELF_1:
                last_self += 1
                ct = _V5_SELF
                offset = last_self
            elif ct == _V5_PARENT_SELF:
                ct = _V5_PARENT
                offset = (i * hunkbytes) // unitbytes
                last_parent = offset
            elif ct == _V5_PARENT_0:
                ct = _V5_PARENT
                offset = last_parent
            elif ct == _V5_PARENT_1:
                last_parent += units_per_hunk
                ct = _V5_PARENT
                offset = last_parent
            else:
                raise ChdError(f"unknown CHD v5 map entry type {ct}")

            base = i * 12
            rawmap[base] = ct
            rawmap[base + 1] = (length >> 16) & 0xFF
            rawmap[base + 2] = (length >> 8) & 0xFF
            rawmap[base + 3] = length & 0xFF
            rawmap[base + 4] = (offset >> 40) & 0xFF
            rawmap[base + 5] = (offset >> 32) & 0xFF
            rawmap[base + 6] = (offset >> 24) & 0xFF
            rawmap[base + 7] = (offset >> 16) & 0xFF
            rawmap[base + 8] = (offset >> 8) & 0xFF
            rawmap[base + 9] = offset & 0xFF
            rawmap[base + 10] = (crc >> 8) & 0xFF
            rawmap[base + 11] = crc & 0xFF

        if binascii.crc_hqx(rawmap, 0xFFFF) != mapcrc:
            raise ChdError("CHD v5 map CRC mismatch")
        self._v5_rawmap = bytes(rawmap)

    def _find_metadata(self, wanted_tag: bytes, index: int = 0) -> bytes | None:
        off = self._meta_offset
        seen = 0
        for _ in range(65536):
            if off == 0:
                return None
            hdr = self._read_at(off, 16)
            tag = hdr[:4]
            length = struct.unpack_from(">I", hdr, 4)[0] & 0x00FFFFFF
            nxt = struct.unpack_from(">Q", hdr, 8)[0]
            if tag == wanted_tag:
                if seen == index:
                    return self._read_at(off + 16, length)
                seen += 1
            off = nxt
        return None

    def _detect_cd(self) -> None:
        raw = self._find_metadata(b"CHT2", 0) or self._find_metadata(b"CHTR", 0)
        if raw is None:
            if self._find_metadata(b"CHCD", 0) is not None:
                raise ChdError("legacy CHCD CD-ROM CHD format is not supported")
            return
        text = raw.rstrip(b"\x00").decode("ascii", "replace")
        self._cd_sector, self._cd_first, self._cd_frames = _parse_cd_track_meta(text, self._logical_bytes)

    def _decompress_codec(self, codec_tag: int, src: bytes, destlen: int) -> bytes:
        tag = codec_tag.to_bytes(4, "big")
        if tag == b"zlib":
            return _decompress_zlib(src, destlen)
        if tag == b"lzma":
            return _decompress_lzma(src, destlen)
        if tag == b"zstd":
            return _decompress_zstd(src, destlen)
        if tag == b"huff":
            return _decompress_huff(src, destlen)
        if tag == b"cdzl":
            return _decompress_cd(src, destlen, _decompress_zlib)
        if tag == b"cdlz":
            return _decompress_cd(src, destlen, _decompress_lzma)
        if tag == b"cdzs":
            return _decompress_cd(src, destlen, _decompress_zstd)
        if tag == b"cdfl":
            return _decompress_cdfl(src, destlen)
        if tag == b"flac":
            return _decompress_flac(src, destlen)
        raise ChdError(f"unsupported CHD codec {tag!r}")

    def _read_hunk(self, index: int, _depth: int = 0) -> bytes:
        if index < 0 or index >= self._total_hunks:
            raise ChdError(f"hunk {index} out of range")
        if _depth > 16:
            raise ChdError("cyclic CHD SELF hunk reference")
        cached = self._cache.get(index)
        if cached is not None:
            self._cache.move_to_end(index)
            return cached

        hb = self._hunk_bytes
        if self._version < 5:
            assert self._v34_map is not None
            base = index * 16
            offset = struct.unpack_from(">Q", self._v34_map, base)[0]
            length = struct.unpack_from(">H", self._v34_map, base + 12)[0] | (self._v34_map[base + 14] << 16)
            etype = self._v34_map[base + 15] & 0x0F
            if etype == _V34_COMPRESSED:
                comp = self._read_at(offset, length)
                if self._compressors[0] in (1, 2):
                    hunk = _decompress_zlib(comp, hb)
                else:
                    raise ChdError(f"unsupported CHD v{self._version} compression {self._compressors[0]}")
            elif etype == _V34_UNCOMPRESSED:
                hunk = self._read_at(offset, hb)
            elif etype == _V34_MINI:
                pat = struct.pack(">Q", offset)
                hunk = (pat * ((hb + 7) // 8))[:hb]
            elif etype == _V34_SELF:
                hunk = self._read_hunk(offset, _depth + 1)
            elif etype == _V34_PARENT:
                raise ChdError("delta CHDs requiring a parent image are not supported")
            else:
                raise ChdError(f"unsupported CHD v3/v4 map entry type {etype}")
        elif not self._compressed:
            assert self._v5_rawmap is not None
            blk = struct.unpack_from(">I", self._v5_rawmap, index * 4)[0]
            hunk = b"\x00" * hb if blk == 0 else self._read_at(blk * hb, hb)
        else:
            assert self._v5_rawmap is not None
            base = index * 12
            ct = self._v5_rawmap[base]
            length = (self._v5_rawmap[base + 1] << 16) | (self._v5_rawmap[base + 2] << 8) | self._v5_rawmap[base + 3]
            offset = int.from_bytes(self._v5_rawmap[base + 4:base + 10], "big")
            if ct <= _V5_COMP_3:
                comp = self._read_at(offset, length)
                hunk = self._decompress_codec(self._compressors[ct], comp, hb)
            elif ct == _V5_NONE:
                hunk = self._read_at(offset, length)
            elif ct == _V5_SELF:
                hunk = self._read_hunk(offset, _depth + 1)
            elif ct == _V5_PARENT:
                raise ChdError("delta CHDs requiring a parent image are not supported")
            else:
                raise ChdError(f"unsupported CHD v5 hunk type {ct}")

        self._cache[index] = hunk
        if len(self._cache) > 8:
            self._cache.popitem(last=False)
        return hunk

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
                byte_off = (frame_idx + self._cd_first) * CHD_FRAME + within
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
        if getattr(self, "_fp", None):
            self._fp.close()
            self._fp = None
        self._cache.clear()
        super().close()


class LibChdrStream(io.RawIOBase):
    """Read-only stream of a CHD image backed by system libchdr when installed."""

    def __init__(self, path: str, lib: ctypes.CDLL) -> None:
        super().__init__()
        self._lib = lib
        self._chd = ctypes.c_void_p()
        name = path.encode("mbcs") if os.name == "nt" else os.fsencode(path)
        err = self._lib.chd_open(name, CHD_OPEN_READ, None, ctypes.byref(self._chd))
        if err:
            self._chd = None
            raise ChdError(self._err_text(err))
        try:
            hdr = self._lib.chd_get_header(self._chd).contents
            self._hunk_bytes = int(hdr.hunkbytes)
            self._logical_bytes = int(hdr.logicalbytes)
            self._hunk_buf = ctypes.create_string_buffer(self._hunk_bytes)
            self._cached_hunk = -1
            self._pos = 0
            self._cd_sector = None
            self._cd_first = 0
            self._cd_frames = 0
            self._detect_cd()
        except Exception:
            self.close()
            raise

    def _err_text(self, code: int) -> str:
        raw = self._lib.chd_error_string(code)
        return raw.decode("utf-8", "replace") if raw else f"chd error {code}"

    def _detect_cd(self) -> None:
        buf = ctypes.create_string_buffer(256)
        out_len = ctypes.c_uint32()
        for tag in ("CHT2", "CHTR"):
            err = self._lib.chd_get_metadata(self._chd, _chd_tag(tag), 0, buf, 255, ctypes.byref(out_len), None, None)
            if err == 0 and out_len.value > 0:
                text = buf.raw[:out_len.value].rstrip(b"\x00").decode("ascii", "replace")
                self._cd_sector, self._cd_first, self._cd_frames = _parse_cd_track_meta(text, self._logical_bytes)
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
                byte_off = (frame_idx + self._cd_first) * CHD_FRAME + within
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


def open_chd(path: str) -> io.RawIOBase:
    """Open a .chd disc image, using libchdr when installed or the built-in pure-Python reader."""
    lib = _try_load_libchdr()
    if lib is not None:
        return LibChdrStream(path, lib)
    return PureChdStream(path)


ChdStream = PureChdStream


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
    raw = open_chd(path) if is_chd(path) else open(path, "rb")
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
