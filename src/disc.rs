//! Pure-Rust disc image reader and verifier for PS1, PS2, and PSP dumps.
//!
//! Supports `.iso` (2048-byte sectors), raw CD `.bin` (2352-byte Mode 1 / Mode 2),
//! `.cue` sheets pointing to them, and compressed `.chd` v3/v4/v5 images
//! (`zlib`, `lzma`, `zstd`, `huff`, `flac`, `cdzl`, `cdlz`, `cdzs`, `cdfl`).

use crate::platform::sha256_hex;
use flate2::read::DeflateDecoder;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub const SECTOR_SIZE: usize = 2048;
pub const RAW_SIZE: usize = 2352;
const SYSTEM_AREA_SECTORS: u64 = 16;
pub const SYNC: [u8; 12] = [
    0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00,
];
const CHD_MAGIC: &[u8; 8] = b"MComprHD";
pub const CHD_FRAME: usize = 2448;
const CHD_V3_HDR: u32 = 120;
const CHD_V4_HDR: u32 = 108;
const CHD_V5_HDR: u32 = 124;
const CHD_MAX_HUNK: u32 = 65536 * 256;
const CHD_END_COOKIE: &[u8; 16] = b"EndOfListCookie ";

const V34_COMPRESSED: u8 = 1;
const V34_UNCOMPRESSED: u8 = 2;
const V34_MINI: u8 = 3;
const V34_SELF: u8 = 4;
const V34_PARENT: u8 = 5;

const V5_COMP_3: u8 = 3;
const V5_NONE: u8 = 4;
const V5_SELF: u8 = 5;
const V5_PARENT: u8 = 6;
const V5_RLE_SMALL: u8 = 7;
const V5_RLE_LARGE: u8 = 8;
const V5_SELF_0: u8 = 9;
const V5_SELF_1: u8 = 10;
const V5_PARENT_SELF: u8 = 11;
const V5_PARENT_0: u8 = 12;
const V5_PARENT_1: u8 = 13;

const VD_PRIMARY: u8 = 1;
const VD_TERMINATOR: u8 = 255;
pub const FLAG_DIRECTORY: u8 = 1 << 1;

pub const DISC_EXTENSIONS: &[&str] = &[".iso", ".chd", ".cue", ".bin"];

fn region_for(prefix: &str) -> Option<&'static str> {
    match prefix {
        "SLUS" | "SCUS" | "ULUS" | "UCUS" => Some("NTSC-U"),
        "SLES" | "SCES" | "ULES" | "UCES" => Some("PAL"),
        "SLPS" | "SLPM" | "SCPS" | "ULJM" | "ULJS" | "UCJS" => Some("NTSC-J"),
        _ => None,
    }
}

fn cd_sector_size(kind: &str) -> Option<usize> {
    match kind {
        "MODE1" | "MODE2_FORM1" => Some(2048),
        "MODE1_RAW" | "MODE2_RAW" => Some(2352),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub enum DiscError {
    Chd(String),
    Other(String),
}

impl std::fmt::Display for DiscError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DiscError::Chd(m) | DiscError::Other(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for DiscError {}

impl From<io::Error> for DiscError {
    fn from(e: io::Error) -> Self {
        DiscError::Other(e.to_string())
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DiscCheck {
    pub path: Option<String>,
    pub status: String,
    pub size: Option<u64>,
    pub boot: Option<String>,
    pub region: Option<String>,
    pub sha256: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct DiscInspect {
    pub platform: Option<String>,
    pub boot: Option<String>,
    pub region: Option<String>,
}

pub fn is_chd(path: &Path) -> bool {
    let mut f = match File::open(path) {
        Ok(f) => f,
        Err(_) => return false,
    };
    let mut magic = [0u8; 8];
    f.read_exact(&mut magic).is_ok() && &magic == CHD_MAGIC
}

pub fn normalize_disc_id(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

// ------------------------------------------------------------------ CRC-16 CCITT (init 0xFFFF, matches libchdr)

pub fn crc16_ccitt(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &b in data {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            if (crc & 0x8000) != 0 {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

// ------------------------------------------------------------------ MSB-first BitReader

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    buf: u64,
    bits: u32,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            buf: 0,
            bits: 0,
        }
    }

    #[inline]
    fn ensure(&mut self, n: u32) {
        while self.bits < n {
            let b = if self.pos < self.data.len() {
                self.data[self.pos] as u64
            } else {
                0
            };
            self.pos += 1;
            self.buf = (self.buf << 8) | b;
            self.bits += 8;
        }
    }

    #[inline]
    fn peek(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        self.ensure(n);
        ((self.buf >> (self.bits - n)) & ((1u64 << n) - 1)) as u32
    }

    #[inline]
    fn remove(&mut self, n: u32) {
        self.bits = self.bits.saturating_sub(n);
        if self.bits > 0 && self.bits < 64 {
            self.buf &= (1u64 << self.bits) - 1;
        } else if self.bits == 0 {
            self.buf = 0;
        }
    }

    #[inline]
    fn read(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        let v = self.peek(n);
        self.remove(n);
        v
    }

    #[inline]
    fn read_signed(&mut self, n: u32) -> i64 {
        let mut v = self.read(n) as i64;
        if n > 0 && (v & (1i64 << (n - 1))) != 0 {
            v -= 1i64 << n;
        }
        v
    }

    fn read_unary(&mut self) -> Result<u32, DiscError> {
        let mut count = 0u32;
        loop {
            if self.bits == 0 {
                if self.pos >= self.data.len() {
                    return Err(DiscError::Chd("truncated FLAC unary code".into()));
                }
                self.buf = self.data[self.pos] as u64;
                self.pos += 1;
                self.bits = 8;
            }
            if self.buf == 0 {
                count += self.bits;
                self.bits = 0;
                continue;
            }
            let bit_len = 64 - self.buf.leading_zeros();
            let lead = self.bits - bit_len;
            count += lead;
            self.bits -= lead + 1;
            if self.bits > 0 {
                self.buf &= (1u64 << self.bits) - 1;
            } else {
                self.buf = 0;
            }
            return Ok(count);
        }
    }

    fn align_byte(&mut self) {
        let rem = self.bits & 7;
        if rem != 0 {
            self.remove(rem);
        }
    }

    fn overflow(&self) -> bool {
        let consumed = self.pos as isize - (self.bits / 8) as isize;
        consumed > self.data.len() as isize
    }
}

// ------------------------------------------------------------------ Huffman (libchdr canonical)

fn build_huffman_lookup(lengths: &[u8], maxbits: u32) -> Result<Vec<u32>, DiscError> {
    let mut bithisto = [0u32; 33];
    for &nb in lengths {
        if nb as u32 > maxbits {
            return Err(DiscError::Chd("invalid Huffman code length".into()));
        }
        bithisto[nb as usize] += 1;
    }

    let mut curstart = 0u32;
    for codelen in (1..=32).rev() {
        let nextstart = (curstart + bithisto[codelen]) >> 1;
        if codelen != 1 && nextstart * 2 != (curstart + bithisto[codelen]) {
            return Err(DiscError::Chd("inconsistent Huffman tree".into()));
        }
        bithisto[codelen] = curstart;
        curstart = nextstart;
    }

    let table_size = 1usize << maxbits;
    let mut lookup = vec![0u32; table_size];
    for (code, &nb) in lengths.iter().enumerate() {
        if nb > 0 {
            let bits_val = bithisto[nb as usize];
            bithisto[nb as usize] = bits_val + 1;
            let entry = ((code as u32) << 5) | ((nb as u32) & 0x1F);
            let shift = maxbits - nb as u32;
            let start = (bits_val as usize) << shift;
            let end = ((bits_val + 1) as usize) << shift;
            if end > table_size || end <= start {
                return Err(DiscError::Chd("Huffman lookup table overflow".into()));
            }
            for slot in &mut lookup[start..end] {
                *slot = entry;
            }
        }
    }
    Ok(lookup)
}

fn huff_import_tree_rle(numcodes: usize, maxbits: u32, br: &mut BitReader<'_>) -> Result<Vec<u32>, DiscError> {
    let numbits = if maxbits >= 16 {
        5
    } else if maxbits >= 8 {
        4
    } else {
        3
    };
    let mut lengths = Vec::with_capacity(numcodes);
    while lengths.len() < numcodes {
        let nb = br.read(numbits) as u8;
        if nb != 1 {
            lengths.push(nb);
        } else {
            let nb2 = br.read(numbits) as u8;
            if nb2 == 1 {
                lengths.push(1);
            } else {
                let rep = br.read(numbits) as usize + 3;
                if lengths.len() + rep > numcodes {
                    return Err(DiscError::Chd("corrupt RLE Huffman tree".into()));
                }
                lengths.extend(std::iter::repeat_n(nb2, rep));
            }
        }
    }
    if br.overflow() {
        return Err(DiscError::Chd("truncated RLE Huffman tree".into()));
    }
    build_huffman_lookup(&lengths, maxbits)
}

fn huff_import_tree_huffman(numcodes: usize, maxbits: u32, br: &mut BitReader<'_>) -> Result<Vec<u32>, DiscError> {
    let mut small_lens = [0u8; 24];
    small_lens[0] = br.read(3) as u8;
    let start = br.read(3) as usize + 1;
    let mut count = 0u32;
    for (idx, slot) in small_lens.iter_mut().enumerate().skip(1) {
        if idx < start || count == 7 {
            *slot = 0;
        } else {
            count = br.read(3);
            *slot = if count == 7 { 0 } else { count as u8 };
        }
    }
    let small_lookup = build_huffman_lookup(&small_lens, 6)?;

    let mut rlefullbits = 0u32;
    let mut temp = numcodes.saturating_sub(9);
    while temp != 0 {
        temp >>= 1;
        rlefullbits += 1;
    }

    let mut lengths = Vec::with_capacity(numcodes);
    let mut last = 0u8;
    while lengths.len() < numcodes {
        let ent = small_lookup[br.peek(6) as usize];
        br.remove(ent & 0x1F);
        let val = ent >> 5;
        if val != 0 {
            last = (val - 1) as u8;
            lengths.push(last);
        } else {
            let mut rep = br.read(3) as usize + 2;
            if rep == 9 {
                rep += br.read(rlefullbits) as usize;
            }
            let take = rep.min(numcodes - lengths.len());
            lengths.extend(std::iter::repeat_n(last, take));
        }
    }
    if lengths.len() != numcodes || br.overflow() {
        return Err(DiscError::Chd("corrupt Huffman tree".into()));
    }
    build_huffman_lookup(&lengths, maxbits)
}

// ------------------------------------------------------------------ CHD Codecs

fn decompress_zlib(src: &[u8], destlen: usize) -> Result<Vec<u8>, DiscError> {
    let mut dec = DeflateDecoder::new(src);
    let mut out = Vec::with_capacity(destlen);
    dec.read_to_end(&mut out)
        .map_err(|e| DiscError::Chd(format!("zlib decompression failed: {e}")))?;
    if out.len() != destlen {
        return Err(DiscError::Chd(format!(
            "zlib hunk length mismatch ({} != {destlen})",
            out.len()
        )));
    }
    Ok(out)
}

fn decompress_lzma(src: &[u8], destlen: usize) -> Result<Vec<u8>, DiscError> {
    let mut cursor = io::Cursor::new(src);
    let mut out = Vec::with_capacity(destlen);
    // chdman encodes LZMA1 raw streams with lc=3, lp=0, pb=2 (prop byte 93).
    // Supply a 5-byte LZMA1 header-less options matching libchdr.
    let mut dict = destlen as u32;
    if dict < 4096 {
        dict = 4096;
    }
    let opts = lzma_rs::decompress::Options {
        unpacked_size: lzma_rs::decompress::UnpackedSize::UseProvided(Some(destlen as u64)),
        memlimit: None,
        allow_incomplete: false,
    };
    // Build raw LZMA1 stream with exact properties (lc=3, lp=0, pb=2) by calling raw reader.
    lzma_rs::lzma_decompress_with_options(
        &mut {
            let mut framed = Vec::with_capacity(13 + src.len());
            framed.push(93u8);
            framed.extend_from_slice(&dict.to_le_bytes());
            framed.extend_from_slice(&(destlen as u64).to_le_bytes());
            framed.extend_from_slice(src);
            io::Cursor::new(framed)
        },
        &mut out,
        &opts,
    )
    .or_else(|_| {
        // Fallback: some encoders emit end-of-payload marker or expect larger dict size
        out.clear();
        let big_dict: u32 = 1 << 24;
        let mut framed = Vec::with_capacity(13 + src.len());
        framed.push(93u8);
        framed.extend_from_slice(&big_dict.to_le_bytes());
        framed.extend_from_slice(&u64::MAX.to_le_bytes());
        framed.extend_from_slice(src);
        let mut c = io::Cursor::new(framed);
        cursor.set_position(0);
        lzma_rs::lzma_decompress(&mut c, &mut out)
    })
    .map_err(|e| DiscError::Chd(format!("lzma decompression failed: {e}")))?;

    if out.len() != destlen {
        out.truncate(destlen);
        if out.len() != destlen {
            return Err(DiscError::Chd(format!(
                "lzma hunk length mismatch ({} != {destlen})",
                out.len()
            )));
        }
    }
    Ok(out)
}

fn decompress_zstd(src: &[u8], destlen: usize) -> Result<Vec<u8>, DiscError> {
    let mut dec = ruzstd::StreamingDecoder::new(src)
        .map_err(|e| DiscError::Chd(format!("zstd init failed: {e}")))?;
    let mut out = Vec::with_capacity(destlen);
    dec.read_to_end(&mut out)
        .map_err(|e| DiscError::Chd(format!("zstd decompression failed: {e}")))?;
    if out.len() != destlen {
        return Err(DiscError::Chd(format!(
            "zstd hunk length mismatch ({} != {destlen})",
            out.len()
        )));
    }
    Ok(out)
}

fn decompress_huff(src: &[u8], destlen: usize) -> Result<Vec<u8>, DiscError> {
    let mut br = BitReader::new(src);
    let lookup = huff_import_tree_huffman(256, 16, &mut br)?;
    let mut out = vec![0u8; destlen];
    for slot in &mut out {
        let ent = lookup[br.peek(16) as usize];
        br.remove(ent & 0x1F);
        *slot = (ent >> 5) as u8;
    }
    if br.overflow() {
        return Err(DiscError::Chd("truncated huff hunk".into()));
    }
    Ok(out)
}

// ------------------------------------------------------------------ FLAC decoder for CHD `cdfl` / `flac`

fn flac_read_utf8(br: &mut BitReader<'_>) -> Result<u64, DiscError> {
    let b0 = br.read(8) as u64;
    if b0 < 0x80 {
        return Ok(b0);
    }
    let (n, mut val) = if (b0 & 0xE0) == 0xC0 {
        (1, b0 & 0x1F)
    } else if (b0 & 0xF0) == 0xE0 {
        (2, b0 & 0x0F)
    } else if (b0 & 0xF8) == 0xF0 {
        (3, b0 & 0x07)
    } else if (b0 & 0xFC) == 0xF8 {
        (4, b0 & 0x03)
    } else if (b0 & 0xFE) == 0xFC {
        (5, b0 & 0x01)
    } else if b0 == 0xFE {
        (6, 0)
    } else {
        return Err(DiscError::Chd("invalid FLAC UTF-8 frame number".into()));
    };
    for _ in 0..n {
        val = (val << 6) | ((br.read(8) as u64) & 0x3F);
    }
    Ok(val)
}

fn flac_decode_residual(
    br: &mut BitReader<'_>,
    blocksize: usize,
    order: usize,
    out: &mut Vec<i64>,
) -> Result<(), DiscError> {
    let method = br.read(2);
    if method != 0 && method != 1 {
        return Err(DiscError::Chd(format!("unsupported FLAC residual method {method}")));
    }
    let param_bits = if method == 0 { 4 } else { 5 };
    let esc_param = (1u32 << param_bits) - 1;
    let porder = br.read(4);
    let nparts = 1usize << porder;
    let part_samples = blocksize >> porder;
    for p in 0..nparts {
        let n = if p == 0 {
            part_samples.saturating_sub(order)
        } else {
            part_samples
        };
        let param = br.read(param_bits);
        if param == esc_param {
            let raw_bits = br.read(5);
            if raw_bits == 0 {
                out.extend(std::iter::repeat_n(0i64, n));
            } else {
                for _ in 0..n {
                    out.push(br.read_signed(raw_bits));
                }
            }
        } else {
            for _ in 0..n {
                let q = br.read_unary()? as u64;
                let r = if param > 0 { br.read(param) as u64 } else { 0 };
                let u = (q << param) | r;
                let s = ((u >> 1) as i64) ^ -((u & 1) as i64);
                out.push(s);
            }
        }
    }
    Ok(())
}

fn flac_decode_subframe(br: &mut BitReader<'_>, blocksize: usize, bps: u32) -> Result<Vec<i64>, DiscError> {
    if br.read(1) != 0 {
        return Err(DiscError::Chd("invalid FLAC subframe pad bit".into()));
    }
    let stype = br.read(6);
    let wasted = if br.read(1) != 0 {
        br.read_unary()? + 1
    } else {
        0
    };
    let eff_bps = bps.saturating_sub(wasted);
    let mut samples = Vec::with_capacity(blocksize);

    match stype {
        0 => {
            let val = br.read_signed(eff_bps);
            samples.resize(blocksize, val);
        }
        1 => {
            for _ in 0..blocksize {
                samples.push(br.read_signed(eff_bps));
            }
        }
        8..=12 => {
            let order = (stype - 8) as usize;
            for _ in 0..order {
                samples.push(br.read_signed(eff_bps));
            }
            flac_decode_residual(br, blocksize, order, &mut samples)?;
            match order {
                1 => {
                    for i in 1..blocksize {
                        samples[i] = samples[i].wrapping_add(samples[i - 1]);
                    }
                }
                2 => {
                    for i in 2..blocksize {
                        samples[i] = samples[i].wrapping_add(2 * samples[i - 1] - samples[i - 2]);
                    }
                }
                3 => {
                    for i in 3..blocksize {
                        samples[i] = samples[i]
                            .wrapping_add(3 * samples[i - 1] - 3 * samples[i - 2] + samples[i - 3]);
                    }
                }
                4 => {
                    for i in 4..blocksize {
                        samples[i] = samples[i].wrapping_add(
                            4 * samples[i - 1] - 6 * samples[i - 2] + 4 * samples[i - 3]
                                - samples[i - 4],
                        );
                    }
                }
                _ => {}
            }
        }
        32..=63 => {
            let order = ((stype & 31) + 1) as usize;
            for _ in 0..order {
                samples.push(br.read_signed(eff_bps));
            }
            let qlp_prec = br.read(4) + 1;
            if qlp_prec == 16 {
                return Err(DiscError::Chd("invalid FLAC LPC precision".into()));
            }
            let qlp_shift = br.read_signed(5);
            let mut coeffs = Vec::with_capacity(order);
            for _ in 0..order {
                coeffs.push(br.read_signed(qlp_prec));
            }
            flac_decode_residual(br, blocksize, order, &mut samples)?;
            if qlp_shift >= 0 {
                let rs = qlp_shift as u32;
                for i in order..blocksize {
                    let mut acc = 0i64;
                    for j in 0..order {
                        acc = acc.wrapping_add(coeffs[j].wrapping_mul(samples[i - j - 1]));
                    }
                    samples[i] = samples[i].wrapping_add(acc >> rs);
                }
            } else {
                let ls = (-qlp_shift) as u32;
                for i in order..blocksize {
                    let mut acc = 0i64;
                    for j in 0..order {
                        acc = acc.wrapping_add(coeffs[j].wrapping_mul(samples[i - j - 1]));
                    }
                    samples[i] = samples[i].wrapping_add(acc << ls);
                }
            }
        }
        _ => {
            return Err(DiscError::Chd(format!("unsupported FLAC subframe type {stype}")));
        }
    }

    if wasted != 0 {
        for s in &mut samples {
            *s <<= wasted;
        }
    }
    Ok(samples)
}

pub fn decode_flac_pcm16(src: &[u8], total_pcm_frames: usize, big_endian: bool) -> Result<Vec<u8>, DiscError> {
    let mut br = BitReader::new(src);
    let mut out = vec![0u8; total_pcm_frames * 4];
    let mut done = 0usize;

    while done < total_pcm_frames {
        let sync = br.read(14);
        if sync != 0x3FFE {
            return Err(DiscError::Chd(format!("bad FLAC frame sync 0x{sync:04x}")));
        }
        if br.read(1) != 0 {
            return Err(DiscError::Chd("invalid FLAC frame reserved bit".into()));
        }
        let _blocking = br.read(1);
        let bs_code = br.read(4);
        let sr_code = br.read(4);
        let ch_code = br.read(4);
        let ss_code = br.read(3);
        if br.read(1) != 0 {
            return Err(DiscError::Chd("invalid FLAC frame reserved2 bit".into()));
        }
        let _ = flac_read_utf8(&mut br)?;

        let blocksize = match bs_code {
            1 => 192,
            2..=5 => 576usize << (bs_code - 2),
            6 => br.read(8) as usize + 1,
            7 => br.read(16) as usize + 1,
            8..=15 => 256usize << (bs_code - 8),
            _ => return Err(DiscError::Chd("reserved FLAC blocksize".into())),
        };
        if sr_code == 12 {
            br.read(8);
        } else if sr_code == 13 || sr_code == 14 {
            br.read(16);
        }
        let bps = match ss_code {
            0 | 4 => 16,
            1 => 8,
            2 => 12,
            5 => 20,
            6 => 24,
            _ => return Err(DiscError::Chd(format!("unsupported FLAC sample size code {ss_code}"))),
        };
        br.read(8); // header CRC-8

        let (left, right) = match ch_code {
            1 => (
                flac_decode_subframe(&mut br, blocksize, bps)?,
                flac_decode_subframe(&mut br, blocksize, bps)?,
            ),
            8 => {
                let l = flac_decode_subframe(&mut br, blocksize, bps)?;
                let s = flac_decode_subframe(&mut br, blocksize, bps + 1)?;
                let r: Vec<i64> = l.iter().zip(s.iter()).map(|(a, b)| a - b).collect();
                (l, r)
            }
            9 => {
                let s = flac_decode_subframe(&mut br, blocksize, bps + 1)?;
                let r = flac_decode_subframe(&mut br, blocksize, bps)?;
                let l: Vec<i64> = r.iter().zip(s.iter()).map(|(a, b)| a + b).collect();
                (l, r)
            }
            10 => {
                let m = flac_decode_subframe(&mut br, blocksize, bps)?;
                let s = flac_decode_subframe(&mut br, blocksize, bps + 1)?;
                let mut l = Vec::with_capacity(blocksize);
                let mut r = Vec::with_capacity(blocksize);
                for (mv, sv) in m.iter().zip(s.iter()) {
                    let m2 = (mv << 1) | (sv & 1);
                    l.push((m2 + sv) >> 1);
                    r.push((m2 - sv) >> 1);
                }
                (l, r)
            }
            _ => return Err(DiscError::Chd(format!("unsupported FLAC channel assignment {ch_code}"))),
        };

        br.align_byte();
        br.read(16); // frame CRC-16

        let take = blocksize.min(total_pcm_frames - done);
        for i in 0..take {
            let l16 = left[i] as i16;
            let r16 = right[i] as i16;
            let off = (done + i) * 4;
            if big_endian {
                out[off..off + 2].copy_from_slice(&l16.to_be_bytes());
                out[off + 2..off + 4].copy_from_slice(&r16.to_be_bytes());
            } else {
                out[off..off + 2].copy_from_slice(&l16.to_le_bytes());
                out[off + 2..off + 4].copy_from_slice(&r16.to_le_bytes());
            }
        }
        done += take;
    }

    Ok(out)
}

fn decompress_flac(src: &[u8], destlen: usize) -> Result<Vec<u8>, DiscError> {
    if src.is_empty() || destlen % 4 != 0 {
        return Err(DiscError::Chd("invalid CHD FLAC hunk".into()));
    }
    let big_endian = match src[0] {
        b'L' => false,
        b'B' => true,
        other => return Err(DiscError::Chd(format!("invalid CHD FLAC endian tag {other}"))),
    };
    decode_flac_pcm16(&src[1..], destlen / 4, big_endian)
}

pub fn decompress_cdfl(src: &[u8], destlen: usize) -> Result<Vec<u8>, DiscError> {
    if destlen % CHD_FRAME != 0 {
        return Err(DiscError::Chd(format!(
            "CDFL hunk size {destlen} is not a multiple of {CHD_FRAME}"
        )));
    }
    let frames = destlen / CHD_FRAME;
    let base = decode_flac_pcm16(src, (frames * RAW_SIZE) / 4, true)?;
    let mut out = vec![0u8; destlen];
    for f in 0..frames {
        let d = f * CHD_FRAME;
        let s = f * RAW_SIZE;
        out[d..d + RAW_SIZE].copy_from_slice(&base[s..s + RAW_SIZE]);
    }
    Ok(out)
}

fn decompress_cd<F>(src: &[u8], destlen: usize, base_fn: F) -> Result<Vec<u8>, DiscError>
where
    F: Fn(&[u8], usize) -> Result<Vec<u8>, DiscError>,
{
    if destlen % CHD_FRAME != 0 {
        return Err(DiscError::Chd(format!(
            "CD hunk size {destlen} is not a multiple of {CHD_FRAME}"
        )));
    }
    let frames = destlen / CHD_FRAME;
    let complen_bytes = if destlen < 65536 { 2 } else { 3 };
    let ecc_bytes = frames.div_ceil(8);
    let header_bytes = ecc_bytes + complen_bytes;
    if src.len() < header_bytes {
        return Err(DiscError::Chd("truncated CD hunk header".into()));
    }
    let mut complen_base = 0usize;
    for &b in &src[ecc_bytes..header_bytes] {
        complen_base = (complen_base << 8) | b as usize;
    }
    if src.len() < header_bytes + complen_base {
        return Err(DiscError::Chd("truncated CD hunk payload".into()));
    }
    let base = base_fn(&src[header_bytes..header_bytes + complen_base], frames * RAW_SIZE)?;
    let mut out = vec![0u8; destlen];
    for f in 0..frames {
        let d = f * CHD_FRAME;
        let s = f * RAW_SIZE;
        out[d..d + RAW_SIZE].copy_from_slice(&base[s..s + RAW_SIZE]);
        if (src[f >> 3] & (1 << (f & 7))) != 0 {
            out[d..d + 12].copy_from_slice(&SYNC);
        }
    }
    Ok(out)
}

// ------------------------------------------------------------------ CHD Stream

pub struct ChdStream {
    file: File,
    file_size: u64,
    version: u32,
    compressors: [u32; 4],
    hunk_bytes: usize,
    total_hunks: usize,
    logical_bytes: u64,
    map_offset: u64,
    meta_offset: u64,
    unit_bytes: u32,
    compressed: bool,
    v34_map: Vec<u8>,
    v5_rawmap: Vec<u8>,
    cache: HashMap<usize, Vec<u8>>,
    cache_order: VecDeque<usize>,
    cd_sector: Option<usize>,
    cd_first: u64,
    cd_frames: u64,
    pos: u64,
}

fn read_u32_be(b: &[u8], off: usize) -> u32 {
    u32::from_be_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn read_u64_be(b: &[u8], off: usize) -> u64 {
    u64::from_be_bytes([
        b[off],
        b[off + 1],
        b[off + 2],
        b[off + 3],
        b[off + 4],
        b[off + 5],
        b[off + 6],
        b[off + 7],
    ])
}

fn read_u48_be(b: &[u8], off: usize) -> u64 {
    ((b[off] as u64) << 40)
        | ((b[off + 1] as u64) << 32)
        | ((b[off + 2] as u64) << 24)
        | ((b[off + 3] as u64) << 16)
        | ((b[off + 4] as u64) << 8)
        | (b[off + 5] as u64)
}

impl ChdStream {
    pub fn open(path: &Path) -> Result<Self, DiscError> {
        let file = File::open(path).map_err(|e| DiscError::Chd(e.to_string()))?;
        let file_size = file.metadata().map_err(|e| DiscError::Chd(e.to_string()))?.len();
        let mut s = Self {
            file,
            file_size,
            version: 0,
            compressors: [0; 4],
            hunk_bytes: 0,
            total_hunks: 0,
            logical_bytes: 0,
            map_offset: 0,
            meta_offset: 0,
            unit_bytes: CHD_FRAME as u32,
            compressed: false,
            v34_map: Vec::new(),
            v5_rawmap: Vec::new(),
            cache: HashMap::new(),
            cache_order: VecDeque::new(),
            cd_sector: None,
            cd_first: 0,
            cd_frames: 0,
            pos: 0,
        };
        s.parse_header()?;
        s.read_map()?;
        s.detect_cd()?;
        Ok(s)
    }

    fn read_at(&mut self, offset: u64, size: usize) -> Result<Vec<u8>, DiscError> {
        if offset.checked_add(size as u64).map_or(true, |end| end > self.file_size) {
            return Err(DiscError::Chd("read past end of CHD file".into()));
        }
        self.file
            .seek(SeekFrom::Start(offset))
            .map_err(|e| DiscError::Chd(e.to_string()))?;
        let mut buf = vec![0u8; size];
        self.file
            .read_exact(&mut buf)
            .map_err(|e| DiscError::Chd(format!("unexpected EOF reading CHD file: {e}")))?;
        Ok(buf)
    }

    fn parse_header(&mut self) -> Result<(), DiscError> {
        let head = self.read_at(0, 16)?;
        if &head[0..8] != CHD_MAGIC {
            return Err(DiscError::Chd("not a CHD file".into()));
        }
        let hdr_len = read_u32_be(&head, 8);
        let version = read_u32_be(&head, 12);
        self.version = version;

        match (version, hdr_len) {
            (3, CHD_V3_HDR) => {
                let raw = self.read_at(0, hdr_len as usize)?;
                let flags = read_u32_be(&raw, 16);
                if (flags & 1) != 0 {
                    return Err(DiscError::Chd(
                        "delta CHDs requiring a parent image are not supported".into(),
                    ));
                }
                let comp0 = read_u32_be(&raw, 20);
                self.compressors = [comp0, 0, 0, 0];
                self.total_hunks = read_u32_be(&raw, 24) as usize;
                self.logical_bytes = read_u64_be(&raw, 28);
                self.meta_offset = read_u64_be(&raw, 36);
                self.hunk_bytes = read_u32_be(&raw, 76) as usize;
                self.map_offset = hdr_len as u64;
                self.unit_bytes = CHD_FRAME as u32;
                self.compressed = comp0 != 0;
            }
            (4, CHD_V4_HDR) => {
                let raw = self.read_at(0, hdr_len as usize)?;
                let flags = read_u32_be(&raw, 16);
                if (flags & 1) != 0 {
                    return Err(DiscError::Chd(
                        "delta CHDs requiring a parent image are not supported".into(),
                    ));
                }
                let comp0 = read_u32_be(&raw, 20);
                self.compressors = [comp0, 0, 0, 0];
                self.total_hunks = read_u32_be(&raw, 24) as usize;
                self.logical_bytes = read_u64_be(&raw, 28);
                self.meta_offset = read_u64_be(&raw, 36);
                self.hunk_bytes = read_u32_be(&raw, 44) as usize;
                self.map_offset = hdr_len as u64;
                self.unit_bytes = CHD_FRAME as u32;
                self.compressed = comp0 != 0;
            }
            (5, CHD_V5_HDR) => {
                let raw = self.read_at(0, hdr_len as usize)?;
                let c0 = read_u32_be(&raw, 16);
                let c1 = read_u32_be(&raw, 20);
                let c2 = read_u32_be(&raw, 24);
                let c3 = read_u32_be(&raw, 28);
                let logical = read_u64_be(&raw, 32);
                let map_off = read_u64_be(&raw, 40);
                let meta_off = read_u64_be(&raw, 48);
                let hunk = read_u32_be(&raw, 56);
                let unit = read_u32_be(&raw, 60);
                if raw[104..124].iter().any(|&b| b != 0) {
                    return Err(DiscError::Chd(
                        "delta CHDs requiring a parent image are not supported".into(),
                    ));
                }
                if hunk == 0 || unit == 0 {
                    return Err(DiscError::Chd("invalid CHD v5 hunk/unit size".into()));
                }
                self.compressors = [c0, c1, c2, c3];
                self.logical_bytes = logical;
                self.map_offset = map_off;
                self.meta_offset = meta_off;
                self.hunk_bytes = hunk as usize;
                self.unit_bytes = unit;
                self.total_hunks = logical.div_ceil(hunk as u64) as usize;
                self.compressed = c0 != 0;
            }
            _ => {
                return Err(DiscError::Chd(format!(
                    "unsupported CHD version {version} (header length {hdr_len})"
                )));
            }
        }

        if self.hunk_bytes == 0
            || self.hunk_bytes >= CHD_MAX_HUNK as usize
            || self.total_hunks == 0
        {
            return Err(DiscError::Chd("invalid CHD geometry".into()));
        }
        if (self.total_hunks as u64) > self.file_size.saturating_mul(8) {
            return Err(DiscError::Chd("corrupt CHD hunk count".into()));
        }
        Ok(())
    }

    fn read_map(&mut self) -> Result<(), DiscError> {
        if self.version < 5 {
            let map_bytes = self.total_hunks * 16;
            self.v34_map = self.read_at(self.map_offset, map_bytes)?;
            let cookie = self.read_at(self.map_offset + map_bytes as u64, 16)?;
            if cookie.as_slice() != CHD_END_COOKIE {
                return Err(DiscError::Chd("corrupt CHD v3/v4 map cookie".into()));
            }
            return Ok(());
        }

        if !self.compressed {
            self.v5_rawmap = self.read_at(self.map_offset, self.total_hunks * 4)?;
            return Ok(());
        }

        let mhdr = self.read_at(self.map_offset, 16)?;
        let mapbytes = read_u32_be(&mhdr, 0) as usize;
        let firstoffs = read_u48_be(&mhdr, 4);
        let mapcrc = u16::from_be_bytes([mhdr[10], mhdr[11]]);
        let lengthbits = mhdr[12] as u32;
        let selfbits = mhdr[13] as u32;
        let parentbits = mhdr[14] as u32;

        let comp_map = self.read_at(self.map_offset + 16, mapbytes)?;
        let mut br = BitReader::new(&comp_map);
        let lookup = huff_import_tree_rle(16, 8, &mut br)?;

        let hunkcount = self.total_hunks;
        let hunkbytes = self.hunk_bytes as u64;
        let unitbytes = self.unit_bytes as u64;
        let units_per_hunk = hunkbytes / unitbytes;

        let mut ctype_arr = vec![0u8; hunkcount];
        let mut repcount = 0usize;
        let mut lastcomp = 0u8;
        for slot in &mut ctype_arr {
            if repcount > 0 {
                *slot = lastcomp;
                repcount -= 1;
                continue;
            }
            let ent = lookup[br.peek(8) as usize];
            br.remove(ent & 0x1F);
            let val = (ent >> 5) as u8;
            if val == V5_RLE_SMALL {
                *slot = lastcomp;
                let e2 = lookup[br.peek(8) as usize];
                br.remove(e2 & 0x1F);
                repcount = 2 + (e2 >> 5) as usize;
            } else if val == V5_RLE_LARGE {
                *slot = lastcomp;
                let e1 = lookup[br.peek(8) as usize];
                br.remove(e1 & 0x1F);
                let e2 = lookup[br.peek(8) as usize];
                br.remove(e2 & 0x1F);
                repcount = 18 + (((e1 >> 5) as usize) << 4) + (e2 >> 5) as usize;
            } else {
                lastcomp = val;
                *slot = val;
            }
        }

        let mut rawmap = vec![0u8; hunkcount * 12];
        let mut curoffset = firstoffs;
        let mut last_self = 0u64;
        let mut last_parent = 0u64;

        for (i, &orig_ct) in ctype_arr.iter().enumerate() {
            let mut ct = orig_ct;
            let mut offset = curoffset;
            let mut length = 0u32;
            let mut crc = 0u16;
            match ct {
                0..=V5_COMP_3 => {
                    length = br.read(lengthbits);
                    curoffset += length as u64;
                    crc = br.read(16) as u16;
                }
                V5_NONE => {
                    length = hunkbytes as u32;
                    curoffset += length as u64;
                    crc = br.read(16) as u16;
                }
                V5_SELF => {
                    offset = br.read(selfbits) as u64;
                    last_self = offset;
                }
                V5_PARENT => {
                    offset = br.read(parentbits) as u64;
                    last_parent = offset;
                }
                V5_SELF_0 => {
                    ct = V5_SELF;
                    offset = last_self;
                }
                V5_SELF_1 => {
                    last_self += 1;
                    ct = V5_SELF;
                    offset = last_self;
                }
                V5_PARENT_SELF => {
                    ct = V5_PARENT;
                    offset = (i as u64 * hunkbytes) / unitbytes;
                    last_parent = offset;
                }
                V5_PARENT_0 => {
                    ct = V5_PARENT;
                    offset = last_parent;
                }
                V5_PARENT_1 => {
                    last_parent += units_per_hunk;
                    ct = V5_PARENT;
                    offset = last_parent;
                }
                _ => {
                    return Err(DiscError::Chd(format!("unknown CHD v5 map entry type {ct}")));
                }
            }

            let base = i * 12;
            rawmap[base] = ct;
            rawmap[base + 1] = ((length >> 16) & 0xFF) as u8;
            rawmap[base + 2] = ((length >> 8) & 0xFF) as u8;
            rawmap[base + 3] = (length & 0xFF) as u8;
            rawmap[base + 4] = ((offset >> 40) & 0xFF) as u8;
            rawmap[base + 5] = ((offset >> 32) & 0xFF) as u8;
            rawmap[base + 6] = ((offset >> 24) & 0xFF) as u8;
            rawmap[base + 7] = ((offset >> 16) & 0xFF) as u8;
            rawmap[base + 8] = ((offset >> 8) & 0xFF) as u8;
            rawmap[base + 9] = (offset & 0xFF) as u8;
            rawmap[base + 10] = ((crc >> 8) & 0xFF) as u8;
            rawmap[base + 11] = (crc & 0xFF) as u8;
        }

        if crc16_ccitt(&rawmap) != mapcrc {
            return Err(DiscError::Chd("CHD v5 map CRC mismatch".into()));
        }
        self.v5_rawmap = rawmap;
        Ok(())
    }

    fn find_metadata(&mut self, wanted: &[u8; 4], index: usize) -> Result<Option<Vec<u8>>, DiscError> {
        let mut off = self.meta_offset;
        let mut seen = 0usize;
        for _ in 0..65536 {
            if off == 0 {
                return Ok(None);
            }
            let hdr = self.read_at(off, 16)?;
            let tag = &hdr[0..4];
            let length = (read_u32_be(&hdr, 4) & 0x00FF_FFFF) as usize;
            let nxt = read_u64_be(&hdr, 8);
            if tag == wanted {
                if seen == index {
                    return Ok(Some(self.read_at(off + 16, length)?));
                }
                seen += 1;
            }
            off = nxt;
        }
        Ok(None)
    }

    fn detect_cd(&mut self) -> Result<(), DiscError> {
        let raw = match self.find_metadata(b"CHT2", 0)? {
            Some(v) => Some(v),
            None => self.find_metadata(b"CHTR", 0)?,
        };
        let raw = match raw {
            Some(v) => v,
            None => {
                if self.find_metadata(b"CHCD", 0)?.is_some() {
                    return Err(DiscError::Chd(
                        "legacy CHCD CD-ROM CHD format is not supported".into(),
                    ));
                }
                return Ok(());
            }
        };
        let trimmed = raw
            .iter()
            .copied()
            .take_while(|&b| b != 0)
            .collect::<Vec<u8>>();
        let text = String::from_utf8_lossy(&trimmed);
        let mut kind = "";
        let mut frames = 0u64;
        let mut pregap = 0u64;
        let mut pgtype = "";
        for part in text.split_whitespace() {
            if let Some((k, v)) = part.split_once(':') {
                match k {
                    "TYPE" => kind = v,
                    "FRAMES" => frames = v.parse().unwrap_or(0),
                    "PREGAP" => pregap = v.parse().unwrap_or(0),
                    "PGTYPE" => pgtype = v,
                    _ => {}
                }
            }
        }
        let sec = cd_sector_size(kind).ok_or_else(|| {
            DiscError::Chd(format!(
                "first track is {}, not a readable data track",
                if kind.is_empty() { "?" } else { kind }
            ))
        })?;
        let total = if frames > 0 {
            frames
        } else {
            self.logical_bytes / CHD_FRAME as u64
        };
        let first = if pgtype.starts_with('V') { pregap } else { 0 };
        if total <= first {
            return Err(DiscError::Chd("first track has no readable sectors".into()));
        }
        self.cd_sector = Some(sec);
        self.cd_first = first;
        self.cd_frames = total - first;
        Ok(())
    }

    fn decompress_codec(&self, codec_tag: u32, src: &[u8], destlen: usize) -> Result<Vec<u8>, DiscError> {
        let tag = codec_tag.to_be_bytes();
        match &tag {
            b"zlib" => decompress_zlib(src, destlen),
            b"lzma" => decompress_lzma(src, destlen),
            b"zstd" => decompress_zstd(src, destlen),
            b"huff" => decompress_huff(src, destlen),
            b"cdzl" => decompress_cd(src, destlen, decompress_zlib),
            b"cdlz" => decompress_cd(src, destlen, decompress_lzma),
            b"cdzs" => decompress_cd(src, destlen, decompress_zstd),
            b"cdfl" => decompress_cdfl(src, destlen),
            b"flac" => decompress_flac(src, destlen),
            _ => Err(DiscError::Chd(format!(
                "unsupported CHD codec {:?}",
                String::from_utf8_lossy(&tag)
            ))),
        }
    }

    fn read_hunk(&mut self, index: usize, depth: u32) -> Result<Vec<u8>, DiscError> {
        if index >= self.total_hunks {
            return Err(DiscError::Chd(format!("hunk {index} out of range")));
        }
        if depth > 16 {
            return Err(DiscError::Chd("cyclic CHD SELF hunk reference".into()));
        }
        if let Some(cached) = self.cache.get(&index) {
            return Ok(cached.clone());
        }

        let hb = self.hunk_bytes;
        let hunk = if self.version < 5 {
            let base = index * 16;
            let offset = read_u64_be(&self.v34_map, base);
            let length = u16::from_be_bytes([self.v34_map[base + 12], self.v34_map[base + 13]])
                as usize
                | ((self.v34_map[base + 14] as usize) << 16);
            let etype = self.v34_map[base + 15] & 0x0F;
            match etype {
                V34_COMPRESSED => {
                    let comp = self.read_at(offset, length)?;
                    if self.compressors[0] == 1 || self.compressors[0] == 2 {
                        decompress_zlib(&comp, hb)?
                    } else {
                        return Err(DiscError::Chd(format!(
                            "unsupported CHD v{} compression {}",
                            self.version, self.compressors[0]
                        )));
                    }
                }
                V34_UNCOMPRESSED => self.read_at(offset, hb)?,
                V34_MINI => {
                    let pat = offset.to_be_bytes();
                    let mut buf = Vec::with_capacity(hb);
                    while buf.len() < hb {
                        let rem = (hb - buf.len()).min(8);
                        buf.extend_from_slice(&pat[..rem]);
                    }
                    buf
                }
                V34_SELF => self.read_hunk(offset as usize, depth + 1)?,
                V34_PARENT => {
                    return Err(DiscError::Chd(
                        "delta CHDs requiring a parent image are not supported".into(),
                    ));
                }
                _ => {
                    return Err(DiscError::Chd(format!(
                        "unsupported CHD v3/v4 map entry type {etype}"
                    )));
                }
            }
        } else if !self.compressed {
            let blk = read_u32_be(&self.v5_rawmap, index * 4) as u64;
            if blk == 0 {
                vec![0u8; hb]
            } else {
                self.read_at(blk * hb as u64, hb)?
            }
        } else {
            let base = index * 12;
            let ct = self.v5_rawmap[base];
            let length = ((self.v5_rawmap[base + 1] as usize) << 16)
                | ((self.v5_rawmap[base + 2] as usize) << 8)
                | (self.v5_rawmap[base + 3] as usize);
            let offset = read_u48_be(&self.v5_rawmap, base + 4);
            match ct {
                0..=V5_COMP_3 => {
                    let codec_tag = self.compressors[ct as usize];
                    let comp = self.read_at(offset, length)?;
                    self.decompress_codec(codec_tag, &comp, hb)?
                }
                V5_NONE => self.read_at(offset, length)?,
                V5_SELF => self.read_hunk(offset as usize, depth + 1)?,
                V5_PARENT => {
                    return Err(DiscError::Chd(
                        "delta CHDs requiring a parent image are not supported".into(),
                    ));
                }
                _ => return Err(DiscError::Chd(format!("unsupported CHD v5 hunk type {ct}"))),
            }
        };

        if self.cache_order.len() >= 8 {
            if let Some(oldest) = self.cache_order.pop_front() {
                self.cache.remove(&oldest);
            }
        }
        self.cache.insert(index, hunk.clone());
        self.cache_order.push_back(index);
        Ok(hunk)
    }

    fn size(&self) -> u64 {
        match self.cd_sector {
            Some(sec) => self.cd_frames * sec as u64,
            None => self.logical_bytes,
        }
    }
}

impl Read for ChdStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let end = self.size();
        if self.pos >= end || buf.is_empty() {
            return Ok(0);
        }
        let mut remaining = buf.len().min((end - self.pos) as usize);
        let mut written = 0usize;
        while remaining > 0 {
            let (hunk_idx, hoff, step) = if let Some(sec) = self.cd_sector {
                let sec64 = sec as u64;
                let frame_idx = self.pos / sec64;
                let within = (self.pos % sec64) as usize;
                let take = remaining.min(sec - within);
                let byte_off = (frame_idx + self.cd_first) * CHD_FRAME as u64 + within as u64;
                let hb = self.hunk_bytes as u64;
                let hi = (byte_off / hb) as usize;
                let ho = (byte_off % hb) as usize;
                (hi, ho, take.min(self.hunk_bytes - ho))
            } else {
                let hb = self.hunk_bytes as u64;
                let hi = (self.pos / hb) as usize;
                let ho = (self.pos % hb) as usize;
                (hi, ho, remaining.min(self.hunk_bytes - ho))
            };
            let hunk = self
                .read_hunk(hunk_idx, 0)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
            buf[written..written + step].copy_from_slice(&hunk[hoff..hoff + step]);
            written += step;
            self.pos += step as u64;
            remaining -= step;
        }
        Ok(written)
    }
}

impl Seek for ChdStream {
    fn seek(&mut self, style: SeekFrom) -> io::Result<u64> {
        let size = self.size() as i128;
        let next = match style {
            SeekFrom::Start(n) => n as i128,
            SeekFrom::Current(d) => self.pos as i128 + d as i128,
            SeekFrom::End(d) => size + d as i128,
        };
        if next < 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "negative seek"));
        }
        self.pos = next as u64;
        Ok(self.pos)
    }
}

// ------------------------------------------------------------------ Raw CD / CUE reader

pub fn cue_data_file(cue_path: &Path) -> Result<PathBuf, DiscError> {
    let bytes = fs::read(cue_path)?;
    let text: String = bytes.iter().map(|&b| b as char).collect(); // latin-1
    let dir = cue_path.parent().unwrap_or_else(|| Path::new("."));
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.len() >= 5 && line[..5].eq_ignore_ascii_case("FILE ") {
            let rest = line[5..].trim_start();
            let name = if let Some(after_q) = rest.strip_prefix('"') {
                after_q.split('"').next().unwrap_or("")
            } else {
                rest.split_whitespace().next().unwrap_or("")
            };
            if !name.is_empty() {
                return Ok(dir.join(name));
            }
        }
    }
    Err(DiscError::Other(format!(
        "{} names no FILE",
        cue_path.display()
    )))
}

pub(crate) trait ReadSeek: Read + Seek {}
impl<T: Read + Seek> ReadSeek for T {}

fn raw_data_offset(stream: &mut dyn ReadSeek) -> Result<Option<usize>, DiscError> {
    let mut head = [0u8; 16];
    let ok16 = stream
        .seek(SeekFrom::Start((16 * RAW_SIZE) as u64))
        .and_then(|_| stream.read_exact(&mut head))
        .is_ok();
    if !ok16 || head[0..12] != SYNC {
        let mut head0 = [0u8; 16];
        let ok0 = stream
            .seek(SeekFrom::Start(0))
            .and_then(|_| stream.read_exact(&mut head0))
            .is_ok();
        if !ok0 || head0[0..12] != SYNC {
            return Ok(None);
        }
        head = head0;
    }
    match head[15] {
        1 => Ok(Some(16)),
        2 => Ok(Some(24)),
        mode => Err(DiscError::Other(format!("Unsupported raw CD sector mode {mode}"))),
    }
}

struct RawSectorStream {
    raw: Box<dyn ReadSeek>,
    data_offset: usize,
    sectors: u64,
    pos: u64,
}

impl RawSectorStream {
    fn new(mut raw: Box<dyn ReadSeek>, data_offset: usize) -> Result<Self, DiscError> {
        let len = raw.seek(SeekFrom::End(0))?;
        Ok(Self {
            raw,
            data_offset,
            sectors: len / RAW_SIZE as u64,
            pos: 0,
        })
    }
}

impl Read for RawSectorStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let end = self.sectors * SECTOR_SIZE as u64;
        if self.pos >= end || buf.is_empty() {
            return Ok(0);
        }
        let mut remaining = buf.len().min((end - self.pos) as usize);
        let mut written = 0usize;
        while remaining > 0 {
            let lsn = self.pos / SECTOR_SIZE as u64;
            let within = (self.pos % SECTOR_SIZE as u64) as usize;
            let take = remaining.min(SECTOR_SIZE - within);
            self.raw.seek(SeekFrom::Start(
                lsn * RAW_SIZE as u64 + self.data_offset as u64 + within as u64,
            ))?;
            let n = self.raw.read(&mut buf[written..written + take])?;
            if n == 0 {
                break;
            }
            written += n;
            self.pos += n as u64;
            remaining -= n;
        }
        Ok(written)
    }
}

impl Seek for RawSectorStream {
    fn seek(&mut self, style: SeekFrom) -> io::Result<u64> {
        let size = (self.sectors * SECTOR_SIZE as u64) as i128;
        let next = match style {
            SeekFrom::Start(n) => n as i128,
            SeekFrom::Current(d) => self.pos as i128 + d as i128,
            SeekFrom::End(d) => size + d as i128,
        };
        if next < 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "negative seek"));
        }
        self.pos = next as u64;
        Ok(self.pos)
    }
}

pub(crate) fn open_image(path: &Path) -> Result<Box<dyn ReadSeek>, DiscError> {
    let target = if path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("cue"))
        .unwrap_or(false)
    {
        cue_data_file(path)?
    } else {
        path.to_path_buf()
    };

    let mut raw: Box<dyn ReadSeek> = if is_chd(&target) {
        Box::new(ChdStream::open(&target)?)
    } else {
        Box::new(File::open(&target)?)
    };

    let offset = raw_data_offset(raw.as_mut())?;
    raw.seek(SeekFrom::Start(0))?;
    match offset {
        None => Ok(raw),
        Some(off) => Ok(Box::new(RawSectorStream::new(raw, off)?)),
    }
}

// ------------------------------------------------------------------ ISO9660 reader

fn both_endian32(buf: &[u8], off: usize) -> Result<u32, DiscError> {
    let le = u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]);
    let be = u32::from_be_bytes([buf[off + 4], buf[off + 5], buf[off + 6], buf[off + 7]]);
    if le != be {
        return Err(DiscError::Other(format!(
            "both-endian32 mismatch at {off}: {le} != {be}"
        )));
    }
    Ok(le)
}

fn both_endian16(buf: &[u8], off: usize) -> Result<u16, DiscError> {
    let le = u16::from_le_bytes([buf[off], buf[off + 1]]);
    let be = u16::from_be_bytes([buf[off + 2], buf[off + 3]]);
    if le != be {
        return Err(DiscError::Other(format!(
            "both-endian16 mismatch at {off}: {le} != {be}"
        )));
    }
    Ok(le)
}

#[derive(Debug, Clone)]
struct DirRecord {
    name: String,
    lba: u32,
    size: u32,
    flags: u8,
}

impl DirRecord {
    fn is_dir(&self) -> bool {
        (self.flags & FLAG_DIRECTORY) != 0
    }
    fn offset(&self) -> u64 {
        self.lba as u64 * SECTOR_SIZE as u64
    }
}

fn parse_identifier(raw: &[u8], flags: u8) -> String {
    if raw.len() == 1 && raw[0] == 0 {
        return ".".into();
    }
    if raw.len() == 1 && raw[0] == 1 {
        return "..".into();
    }
    let mut name = String::from_utf8_lossy(raw).into_owned();
    if (flags & FLAG_DIRECTORY) == 0 {
        if let Some((head, _)) = name.split_once(';') {
            name = head.to_string();
        }
        if let Some(stripped) = name.strip_suffix('.') {
            name = stripped.to_string();
        }
    }
    name
}

struct Iso9660 {
    stream: Box<dyn ReadSeek>,
    root: DirRecord,
}

impl Iso9660 {
    fn open(mut stream: Box<dyn ReadSeek>) -> Result<Self, DiscError> {
        let mut lba = SYSTEM_AREA_SECTORS;
        let mut root: Option<DirRecord> = None;
        loop {
            stream.seek(SeekFrom::Start(lba * SECTOR_SIZE as u64))?;
            let mut sector = [0u8; SECTOR_SIZE];
            stream.read_exact(&mut sector)?;
            let vd_type = sector[0];
            if &sector[1..6] != b"CD001" {
                return Err(DiscError::Other(format!("missing CD001 signature at LBA {lba}")));
            }
            if vd_type == VD_TERMINATOR {
                break;
            }
            if vd_type == VD_PRIMARY && root.is_none() {
                let bs = both_endian16(&sector, 128)?;
                if bs as usize != SECTOR_SIZE {
                    return Err(DiscError::Other(format!("unsupported logical block size {bs}")));
                }
                let (rec, _) = Self::parse_record(&sector[156..190], 0)?;
                root = rec;
            }
            lba += 1;
            if lba > SYSTEM_AREA_SECTORS + 64 {
                return Err(DiscError::Other("no volume descriptor terminator found".into()));
            }
        }
        let root = root.ok_or_else(|| DiscError::Other("image has no primary volume descriptor".into()))?;
        Ok(Self { stream, root })
    }

    fn parse_record(buf: &[u8], off: usize) -> Result<(Option<DirRecord>, usize), DiscError> {
        if off >= buf.len() {
            return Ok((None, 0));
        }
        let length = buf[off] as usize;
        if length == 0 {
            return Ok((None, 0));
        }
        if off + 33 > buf.len() || off + length > buf.len() {
            return Err(DiscError::Other("truncated ISO directory record".into()));
        }
        let lba = both_endian32(buf, off + 2)?;
        let size = both_endian32(buf, off + 10)?;
        let flags = buf[off + 25];
        let name_len = buf[off + 32] as usize;
        if off + 33 + name_len > buf.len() {
            return Err(DiscError::Other("truncated ISO directory entry name".into()));
        }
        let name = parse_identifier(&buf[off + 33..off + 33 + name_len], flags);
        Ok((Some(DirRecord { name, lba, size, flags }), length))
    }

    fn list_dir(&mut self, dir: &DirRecord) -> Result<Vec<DirRecord>, DiscError> {
        let sector_count = (dir.size as usize).div_ceil(SECTOR_SIZE);
        let want = sector_count * SECTOR_SIZE;
        self.stream.seek(SeekFrom::Start(dir.offset()))?;
        let mut data = vec![0u8; want];
        self.stream.read_exact(&mut data)?;

        let mut entries = Vec::new();
        let mut off = 0usize;
        while off < dir.size as usize {
            if data[off] == 0 {
                off = (off / SECTOR_SIZE + 1) * SECTOR_SIZE;
                continue;
            }
            let (rec, consumed) = Self::parse_record(&data, off)?;
            if consumed == 0 {
                break;
            }
            off += consumed;
            if let Some(r) = rec {
                if r.name != "." && r.name != ".." {
                    entries.push(r);
                }
            }
        }
        Ok(entries)
    }

    fn find(&mut self, path: &str) -> Result<Option<DirRecord>, DiscError> {
        let mut current = self.root.clone();
        for part in path.trim_matches('/').split('/') {
            if part.is_empty() {
                continue;
            }
            let entries = self.list_dir(&current)?;
            let next = entries
                .into_iter()
                .find(|e| e.name.eq_ignore_ascii_case(part));
            match next {
                Some(r) => current = r,
                None => return Ok(None),
            }
        }
        Ok(Some(current))
    }

    fn read_file(&mut self, rec: &DirRecord) -> Result<Vec<u8>, DiscError> {
        if rec.is_dir() {
            return Err(DiscError::Other(format!("'{}' is a directory", rec.name)));
        }
        self.stream.seek(SeekFrom::Start(rec.offset()))?;
        let mut out = vec![0u8; rec.size as usize];
        self.stream.read_exact(&mut out)?;
        Ok(out)
    }
}

// ------------------------------------------------------------------ PSP PARAM.SFO

pub fn parse_psp_param_sfo(data: &[u8]) -> BTreeMap<String, String> {
    let mut result = BTreeMap::new();
    if data.len() < 20 || &data[0..4] != b"\x00PSF" {
        return result;
    }
    let key_off = u32::from_le_bytes([data[8], data[9], data[10], data[11]]) as usize;
    let data_off = u32::from_le_bytes([data[12], data[13], data[14], data[15]]) as usize;
    let count = u32::from_le_bytes([data[16], data[17], data[18], data[19]]) as usize;

    for i in 0..count.min(256) {
        let pos = 20 + i * 16;
        if pos + 16 > data.len() {
            break;
        }
        let k_rel = u16::from_le_bytes([data[pos], data[pos + 1]]) as usize;
        let fmt = u16::from_le_bytes([data[pos + 2], data[pos + 3]]);
        let d_len = u32::from_le_bytes([data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]]) as usize;
        let d_rel = u32::from_le_bytes([data[pos + 12], data[pos + 13], data[pos + 14], data[pos + 15]]) as usize;
        let k_start = key_off + k_rel;
        if k_start >= data.len() {
            continue;
        }
        let Some(k_rel_end) = data[k_start..].iter().position(|&b| b == 0) else {
            continue;
        };
        let key = String::from_utf8_lossy(&data[k_start..k_start + k_rel_end]).into_owned();
        if fmt == 0x0204 || fmt == 0x0004 {
            let v_start = data_off + d_rel;
            let v_end = (v_start + d_len).min(data.len());
            if v_start <= v_end {
                let raw = &data[v_start..v_end];
                let end = raw.iter().rposition(|&b| b != 0).map_or(0, |idx| idx + 1);
                result.insert(key, String::from_utf8_lossy(&raw[..end]).into_owned());
            }
        }
    }
    result
}

// ------------------------------------------------------------------ SYSTEM.CNF parsing

fn extract_cnf_boot(cnf: &str, key_name: &str, scheme: &str) -> Option<String> {
    for raw_line in cnf.lines() {
        let line = raw_line.trim();
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        if !k.trim().eq_ignore_ascii_case(key_name) {
            continue;
        }
        let val = v.trim();
        let lower = val.to_ascii_lowercase();
        let lower_scheme = scheme.to_ascii_lowercase();
        if let Some(pos) = lower.find(&lower_scheme) {
            let rest = val[pos + scheme.len()..].trim_start_matches(['\\', '/']);
            let boot = rest
                .split(|c: char| c == ';' || c.is_whitespace())
                .next()
                .unwrap_or("");
            if !boot.is_empty() {
                return Some(boot.to_string());
            }
        }
    }
    None
}

// ------------------------------------------------------------------ Public inspection & verification

pub fn inspect_disc(path: &Path) -> Result<DiscInspect, DiscError> {
    let stream = open_image(path)?;
    let mut iso = Iso9660::open(stream)?;

    if let Some(rec) = iso.find("PSP_GAME/PARAM.SFO")? {
        let sfo = parse_psp_param_sfo(&iso.read_file(&rec)?);
        if let Some(disc_id) = sfo.get("DISC_ID").map(|s| s.trim()).filter(|s| !s.is_empty()) {
            let boot = if !disc_id.contains('-') && disc_id.len() > 4 {
                format!("{}-{}", &disc_id[..4], &disc_id[4..])
            } else {
                disc_id.to_string()
            };
            let prefix = disc_id.chars().take(4).collect::<String>().to_ascii_uppercase();
            return Ok(DiscInspect {
                platform: Some("PSP".into()),
                boot: Some(boot),
                region: region_for(&prefix).map(String::from),
            });
        }
    }

    let Some(cnf_rec) = iso.find("SYSTEM.CNF")? else {
        return Ok(DiscInspect {
            platform: None,
            boot: None,
            region: None,
        });
    };
    let cnf = String::from_utf8_lossy(&iso.read_file(&cnf_rec)?).into_owned();

    if let Some(boot) = extract_cnf_boot(&cnf, "BOOT2", "cdrom0:") {
        let prefix = boot.chars().take(4).collect::<String>().to_ascii_uppercase();
        return Ok(DiscInspect {
            platform: Some("PS2".into()),
            boot: Some(boot),
            region: region_for(&prefix).map(String::from),
        });
    }
    if let Some(boot) = extract_cnf_boot(&cnf, "BOOT", "cdrom:") {
        let prefix = boot.chars().take(4).collect::<String>().to_ascii_uppercase();
        return Ok(DiscInspect {
            platform: Some("PS1".into()),
            boot: Some(boot),
            region: region_for(&prefix).map(String::from),
        });
    }
    Ok(DiscInspect {
        platform: None,
        boot: None,
        region: None,
    })
}

pub fn check_disc(
    path: Option<&Path>,
    platform: &str,
    executable: Option<&str>,
    expected_sha256: Option<&str>,
    alt_executables: &[String],
) -> DiscCheck {
    let mut info = DiscCheck {
        path: path.map(|p| p.to_string_lossy().into_owned()),
        status: "missing".into(),
        size: None,
        boot: None,
        region: None,
        sha256: None,
        message: "Choose your disc image (.iso, .chd, or a .cue with its .bin).".into(),
    };
    let Some(path) = path else {
        return info;
    };
    let Ok(meta) = fs::metadata(path) else {
        info.status = "not_found".into();
        info.message = "There's no file at that path.".into();
        return info;
    };
    info.size = Some(meta.len());

    let mut allowed = Vec::new();
    if let Some(e) = executable {
        allowed.push(normalize_disc_id(e));
    }
    for a in alt_executables {
        allowed.push(normalize_disc_id(a));
    }

    let result: Result<(), DiscError> = (|| {
        let stream = open_image(path)?;
        let mut iso = Iso9660::open(stream)?;

        if platform == "PSP" {
            let Some(rec) = iso.find("PSP_GAME/PARAM.SFO")? else {
                info.status = "wrong_disc".into();
                info.message = "This isn't a PSP UMD image (missing PSP_GAME/PARAM.SFO).".into();
                return Ok(());
            };
            let sfo = parse_psp_param_sfo(&iso.read_file(&rec)?);
            let disc_id = sfo.get("DISC_ID").map(|s| s.trim()).unwrap_or("");
            if disc_id.is_empty() {
                info.status = "wrong_disc".into();
                info.message = "PSP PARAM.SFO has no DISC_ID.".into();
                return Ok(());
            }
            let boot = if !disc_id.contains('-') && disc_id.len() > 4 {
                format!("{}-{}", &disc_id[..4], &disc_id[4..])
            } else {
                disc_id.to_string()
            };
            let prefix = disc_id.chars().take(4).collect::<String>().to_ascii_uppercase();
            info.boot = Some(boot.clone());
            info.region = region_for(&prefix).map(String::from);
            if !allowed.is_empty() && !allowed.contains(&normalize_disc_id(&boot)) {
                info.status = "wrong_disc".into();
                info.message = format!(
                    "This is another PSP game ({boot}). Expected {}.",
                    executable.unwrap_or("")
                );
                return Ok(());
            }
            info.status = "verified".into();
            info.message = match &info.region {
                Some(r) => format!("Verified: {boot} ({r})."),
                None => format!("Verified: {boot}."),
            };
            return Ok(());
        }

        let Some(cnf_rec) = iso.find("SYSTEM.CNF")? else {
            info.status = "wrong_disc".into();
            info.message = format!("This isn't a {platform} disc: it has no SYSTEM.CNF.");
            return Ok(());
        };
        let cnf = String::from_utf8_lossy(&iso.read_file(&cnf_rec)?).into_owned();
        let boot = if platform == "PS2" {
            match extract_cnf_boot(&cnf, "BOOT2", "cdrom0:") {
                Some(b) => b,
                None => {
                    info.status = "wrong_disc".into();
                    info.message = "This isn't a PlayStation 2 game disc (no BOOT2 line).".into();
                    return Ok(());
                }
            }
        } else {
            match extract_cnf_boot(&cnf, "BOOT", "cdrom:") {
                Some(b) => b,
                None => {
                    info.status = "wrong_disc".into();
                    info.message = "This isn't a PlayStation 1 game disc (no BOOT line).".into();
                    return Ok(());
                }
            }
        };

        let prefix = boot.chars().take(4).collect::<String>().to_ascii_uppercase();
        info.boot = Some(boot.clone());
        info.region = region_for(&prefix).map(String::from);
        if !allowed.is_empty() && !allowed.contains(&normalize_disc_id(&boot)) {
            info.status = "wrong_disc".into();
            info.message = format!(
                "This is another game's disc ({boot}). Expected {}.",
                executable.unwrap_or("")
            );
            return Ok(());
        }

        if let Some(expected) = expected_sha256 {
            let Some(elf_rec) = iso.find(&boot)? else {
                info.status = "wrong_disc".into();
                info.message = format!(
                    "This disc names {boot} in SYSTEM.CNF, but the file is missing."
                );
                return Ok(());
            };
            let elf_data = iso.read_file(&elf_rec)?;
            let digest = sha256_hex(&elf_data);
            info.sha256 = Some(digest.clone());
            if !digest.eq_ignore_ascii_case(expected) {
                info.status = "bad_hash".into();
                info.message = format!(
                    "This {boot} image's checksum doesn't match (bad dump or unsupported revision; got {}...).",
                    &digest[..12]
                );
                return Ok(());
            }
        }

        info.status = "verified".into();
        info.message = match &info.region {
            Some(r) => format!("Verified: {boot} ({r})."),
            None => format!("Verified: {boot}."),
        };
        Ok(())
    })();

    if let Err(err) = result {
        info.status = "unreadable".into();
        info.message = match err {
            DiscError::Chd(m) => format!("This CHD can't be read: {m}"),
            DiscError::Other(_) => "This file isn't a disc image the launcher can read.".into(),
        };
    }

    info
}
