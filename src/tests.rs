//! Unit and integration tests for the NEST Rust backend (no network required).

use crate::api;
use crate::assets;
use crate::disc::{self, DiscCheck, FLAG_DIRECTORY, SECTOR_SIZE, SYNC};
use crate::ini;
use crate::launcher::NestLauncher;
use crate::platform;
use crate::releases;
use flate2::write::DeflateEncoder;
use flate2::Compression;
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let mut nonce = [0u8; 8];
        getrandom::getrandom(&mut nonce).expect("getrandom");
        let hex: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
        let path = std::env::temp_dir().join(format!("nest_test_{prefix}_{hex}"));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn both32(val: u32) -> [u8; 8] {
    let mut out = [0u8; 8];
    out[..4].copy_from_slice(&val.to_le_bytes());
    out[4..].copy_from_slice(&val.to_be_bytes());
    out
}

fn both16(val: u16) -> [u8; 4] {
    let mut out = [0u8; 4];
    out[..2].copy_from_slice(&val.to_le_bytes());
    out[2..].copy_from_slice(&val.to_be_bytes());
    out
}

fn dir_record(name: &[u8], lba: u32, size: u32, is_dir: bool) -> Vec<u8> {
    let mut rec = vec![0u8; 33 + name.len()];
    rec[2..10].copy_from_slice(&both32(lba));
    rec[10..18].copy_from_slice(&both32(size));
    rec[25] = if is_dir { FLAG_DIRECTORY } else { 0 };
    rec[28..32].copy_from_slice(&both16(1));
    rec[32] = name.len() as u8;
    rec[33..33 + name.len()].copy_from_slice(name);
    if rec.len() % 2 == 1 {
        rec.push(0);
    }
    rec[0] = rec.len() as u8;
    rec
}

fn build_synthetic_iso(files: &[(&str, &[u8])]) -> Vec<u8> {
    let root_lba: u32 = 18;
    let mut next_lba: u32 = 19;
    let mut file_entries = Vec::new();
    let mut file_blobs = Vec::new();

    for &(fname, content) in files {
        let ident = format!("{};1", fname.to_ascii_uppercase());
        file_entries.push(dir_record(
            ident.as_bytes(),
            next_lba,
            content.len() as u32,
            false,
        ));
        let sectors = std::cmp::max(1, content.len().div_ceil(SECTOR_SIZE));
        let mut padded = vec![0u8; sectors * SECTOR_SIZE];
        padded[..content.len()].copy_from_slice(content);
        file_blobs.push((next_lba, padded));
        next_lba += sectors as u32;
    }

    let mut root_sector = Vec::new();
    root_sector.extend(dir_record(&[0], root_lba, SECTOR_SIZE as u32, true));
    root_sector.extend(dir_record(&[1], root_lba, SECTOR_SIZE as u32, true));
    for rec in file_entries {
        root_sector.extend(rec);
    }
    root_sector.resize(SECTOR_SIZE, 0);

    let mut pvd = vec![0u8; SECTOR_SIZE];
    pvd[0] = 1;
    pvd[1..6].copy_from_slice(b"CD001");
    pvd[6] = 1;
    pvd[40..52].copy_from_slice(b"ARMORED_CORE");
    for b in &mut pvd[52..72] {
        *b = b' ';
    }
    pvd[80..88].copy_from_slice(&both32(next_lba));
    pvd[128..132].copy_from_slice(&both16(SECTOR_SIZE as u16));
    let root_rec = dir_record(&[0], root_lba, SECTOR_SIZE as u32, true);
    pvd[156..156 + root_rec.len()].copy_from_slice(&root_rec);

    let mut vdst = vec![0u8; SECTOR_SIZE];
    vdst[0] = 255;
    vdst[1..6].copy_from_slice(b"CD001");
    vdst[6] = 1;

    let mut buf = vec![0u8; next_lba as usize * SECTOR_SIZE];
    buf[16 * SECTOR_SIZE..17 * SECTOR_SIZE].copy_from_slice(&pvd);
    buf[17 * SECTOR_SIZE..18 * SECTOR_SIZE].copy_from_slice(&vdst);
    buf[root_lba as usize * SECTOR_SIZE..(root_lba as usize + 1) * SECTOR_SIZE]
        .copy_from_slice(&root_sector);
    for (lba, blob) in file_blobs {
        let off = lba as usize * SECTOR_SIZE;
        buf[off..off + blob.len()].copy_from_slice(&blob);
    }
    buf
}

fn deflate_raw(raw: &[u8]) -> Vec<u8> {
    let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
    enc.write_all(raw).expect("deflate write");
    enc.finish().expect("deflate finish")
}

fn zstd_compress(raw: &[u8]) -> Vec<u8> {
    let mut child = Command::new("zstd")
        .args(["-q", "-c"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("zstd CLI must be available for zstd CHD test");
    child.stdin.as_mut().unwrap().write_all(raw).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "zstd failed");
    out.stdout
}

struct BitWriter {
    buf: u64,
    bits: u32,
    out: Vec<u8>,
}

impl BitWriter {
    fn new() -> Self {
        Self {
            buf: 0,
            bits: 0,
            out: Vec::new(),
        }
    }

    fn write(&mut self, val: u64, n: u32) {
        let mask = if n == 64 { u64::MAX } else { (1u64 << n) - 1 };
        self.buf = (self.buf << n) | (val & mask);
        self.bits += n;
        while self.bits >= 8 {
            self.bits -= 8;
            self.out.push(((self.buf >> self.bits) & 0xFF) as u8);
            let keep = if self.bits == 0 {
                0
            } else {
                (1u64 << self.bits) - 1
            };
            self.buf &= keep;
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.bits > 0 {
            self.out.push(((self.buf << (8 - self.bits)) & 0xFF) as u8);
        }
        self.out
    }
}

fn build_chd_v5(
    payload: &[u8],
    hunkbytes: usize,
    unitbytes: usize,
    codec: &[u8; 4],
    meta: &[(&[u8; 4], &[u8])],
) -> Vec<u8> {
    let logicalbytes = payload.len();
    let hunkcount = logicalbytes.div_ceil(hunkbytes);
    let mut padded = vec![0u8; hunkcount * hunkbytes];
    padded[..logicalbytes].copy_from_slice(payload);

    let compress_hunk = |raw: &[u8]| -> Vec<u8> {
        if codec == b"zlib" {
            return deflate_raw(raw);
        }
        if codec == b"zstd" {
            return zstd_compress(raw);
        }
        let frames = raw.len() / 2448;
        let ecc_bytes = frames.div_ceil(8);
        let complen_bytes = if raw.len() < 65536 { 2 } else { 3 };
        let mut ecc_flags = vec![0u8; ecc_bytes];
        let mut base_buf = Vec::with_capacity(frames * 2352);
        let mut sub_buf = Vec::with_capacity(frames * 96);
        for f in 0..frames {
            let mut sec = raw[f * 2448..f * 2448 + 2352].to_vec();
            if sec[..12] == SYNC {
                ecc_flags[f >> 3] |= 1 << (f & 7);
                sec[..12].fill(0);
            }
            base_buf.extend_from_slice(&sec);
            sub_buf.extend_from_slice(&raw[f * 2448 + 2352..(f + 1) * 2448]);
        }
        let (comp_base, comp_sub) = if codec == b"cdzl" {
            (deflate_raw(&base_buf), deflate_raw(&sub_buf))
        } else {
            (zstd_compress(&base_buf), zstd_compress(&sub_buf))
        };
        let mut out = Vec::new();
        out.extend_from_slice(&ecc_flags);
        let blen = comp_base.len() as u32;
        if complen_bytes == 2 {
            out.extend_from_slice(&(blen as u16).to_be_bytes());
        } else {
            out.push(((blen >> 16) & 0xFF) as u8);
            out.push(((blen >> 8) & 0xFF) as u8);
            out.push((blen & 0xFF) as u8);
        }
        out.extend_from_slice(&comp_base);
        out.extend_from_slice(&comp_sub);
        out
    };

    let firstoffs: u64 = 124;
    let mut hunk_blobs = Vec::new();
    let mut seen: BTreeMap<Vec<u8>, u64> = BTreeMap::new();
    let mut entries: Vec<(u8, u32, u64, u16)> = Vec::with_capacity(hunkcount);

    for i in 0..hunkcount {
        let raw = &padded[i * hunkbytes..(i + 1) * hunkbytes];
        if let Some(&prev) = seen.get(raw) {
            entries.push((5, 0, prev, 0));
        } else {
            seen.insert(raw.to_vec(), i as u64);
            let comp = compress_hunk(raw);
            let crc = disc::crc16_ccitt(raw);
            let off = firstoffs + hunk_blobs.len() as u64;
            entries.push((0, comp.len() as u32, off, crc));
            hunk_blobs.extend_from_slice(&comp);
        }
    }

    let mut rawmap = vec![0u8; hunkcount * 12];
    let mut max_len: u32 = 1;
    let mut max_self: u64 = 1;
    for (i, &(ct, ln, off, crc)) in entries.iter().enumerate() {
        let b = i * 12;
        rawmap[b] = ct;
        rawmap[b + 1] = ((ln >> 16) & 0xFF) as u8;
        rawmap[b + 2] = ((ln >> 8) & 0xFF) as u8;
        rawmap[b + 3] = (ln & 0xFF) as u8;
        for j in 0..6 {
            rawmap[b + 4 + j] = ((off >> (8 * (5 - j))) & 0xFF) as u8;
        }
        rawmap[b + 10..b + 12].copy_from_slice(&crc.to_be_bytes());
        if ct <= 3 {
            max_len = max_len.max(ln);
        } else if ct == 5 {
            max_self = max_self.max(off);
        }
    }

    let mapcrc = disc::crc16_ccitt(&rawmap);
    let lb = 32 - max_len.leading_zeros();
    let sb = 64 - max_self.leading_zeros();

    let mut bw = BitWriter::new();
    for _ in 0..16 {
        bw.write(4, 4);
    }
    for &(ct, _, _, _) in &entries {
        bw.write(ct as u64, 4);
    }
    for &(ct, ln, off, crc) in &entries {
        if ct <= 3 {
            bw.write(ln as u64, lb);
            bw.write(crc as u64, 16);
        } else if ct == 5 {
            bw.write(off, sb);
        }
    }
    let cm = bw.finish();

    let mapoffset = firstoffs + hunk_blobs.len() as u64;
    let mut mh = Vec::with_capacity(16);
    mh.extend_from_slice(&(cm.len() as u32).to_be_bytes());
    for j in 0..6 {
        mh.push(((firstoffs >> (8 * (5 - j))) & 0xFF) as u8);
    }
    mh.extend_from_slice(&mapcrc.to_be_bytes());
    mh.push(lb as u8);
    mh.push(sb as u8);
    mh.push(0);
    mh.push(0);

    let metaoffset = if meta.is_empty() {
        0u64
    } else {
        mapoffset + 16 + cm.len() as u64
    };
    let mut mb = Vec::new();
    for (idx, &(tag, data)) in meta.iter().enumerate() {
        let nxt = if idx + 1 < meta.len() {
            metaoffset + mb.len() as u64 + 16 + data.len() as u64
        } else {
            0u64
        };
        mb.extend_from_slice(tag);
        mb.extend_from_slice(&(((1u32) << 24) | data.len() as u32).to_be_bytes());
        mb.extend_from_slice(&nxt.to_be_bytes());
        mb.extend_from_slice(data);
    }

    let mut hdr = vec![0u8; 124];
    hdr[..8].copy_from_slice(b"MComprHD");
    hdr[8..12].copy_from_slice(&124u32.to_be_bytes());
    hdr[12..16].copy_from_slice(&5u32.to_be_bytes());
    hdr[16..20].copy_from_slice(codec);
    hdr[32..40].copy_from_slice(&(logicalbytes as u64).to_be_bytes());
    hdr[40..48].copy_from_slice(&mapoffset.to_be_bytes());
    hdr[48..56].copy_from_slice(&metaoffset.to_be_bytes());
    hdr[56..60].copy_from_slice(&(hunkbytes as u32).to_be_bytes());
    hdr[60..64].copy_from_slice(&(unitbytes as u32).to_be_bytes());

    let mut out = Vec::new();
    out.extend_from_slice(&hdr);
    out.extend_from_slice(&hunk_blobs);
    out.extend_from_slice(&mh);
    out.extend_from_slice(&cm);
    out.extend_from_slice(&mb);
    out
}

#[test]
fn test_parse_and_format_ini_affogato_compat() {
    let raw = "\u{feff}resolution = 4x \r\n# comment=1\n\n  vsync\t=on\r\nbind.keyboard.play.cross=SPACE\n"
        .as_bytes();
    let parsed = ini::parse_ini(raw);
    assert_eq!(parsed.get("resolution").map(String::as_str), Some("4x"));
    assert_eq!(parsed.get("vsync").map(String::as_str), Some("on"));
    assert_eq!(
        parsed.get("bind.keyboard.play.cross").map(String::as_str),
        Some("SPACE")
    );
    assert_eq!(parsed.len(), 3);

    let mut map = BTreeMap::new();
    map.insert("vsync".into(), "on".into());
    map.insert("aspect".into(), "16:9".into());
    let linux = ini::format_ini(&map, "linux");
    assert_eq!(
        linux,
        format!("{}aspect=16:9\nvsync=on\n", ini::HEADER).into_bytes()
    );
    let win = ini::format_ini(&map, "windows");
    assert_eq!(
        win,
        format!("{}aspect=16:9\nvsync=on\n", ini::HEADER)
            .replace('\n', "\r\n")
            .into_bytes()
    );
}

#[test]
fn test_ps2_and_ps1_iso_verification() {
    let tmp = TempDir::new("iso");
    let elf = b"\x7fELF-fake-ac2-payload";
    let sha = platform::sha256_hex(elf);
    let iso = build_synthetic_iso(&[
        ("SYSTEM.CNF", b"BOOT2 = cdrom0:\\SLUS_200.14;1\r\nVER = 1.00\r\n"),
        ("SLUS_200.14", elf),
    ]);
    let iso_path = tmp.path().join("AC2.iso");
    fs::write(&iso_path, &iso).unwrap();

    let ok = disc::check_disc(Some(&iso_path), "PS2", Some("SLUS_200.14"), Some(&sha), &[]);
    assert_eq!(ok.status, "verified");
    assert_eq!(ok.boot.as_deref(), Some("SLUS_200.14"));
    assert_eq!(ok.region.as_deref(), Some("NTSC-U"));

    let bad_hash = disc::check_disc(Some(&iso_path), "PS2", Some("SLUS_200.14"), Some(&"0".repeat(64)), &[]);
    assert_eq!(bad_hash.status, "bad_hash");

    let wrong = disc::check_disc(Some(&iso_path), "PS2", Some("SLUS_202.49"), None, &[]);
    assert_eq!(wrong.status, "wrong_disc");

    let ps1_iso = build_synthetic_iso(&[("SYSTEM.CNF", b"BOOT = cdrom:\\SCUS_941.82;1\r\n")]);
    let ps1_path = tmp.path().join("AC1.iso");
    fs::write(&ps1_path, &ps1_iso).unwrap();
    let res = disc::check_disc(
        Some(&ps1_path),
        "PS1",
        Some("SCUS_941.82"),
        None,
        &["SLUS_013.23".to_string()],
    );
    assert_eq!(res.status, "verified");
    assert_eq!(res.boot.as_deref(), Some("SCUS_941.82"));
}

#[test]
fn test_chd_v5_dvd_and_cd_verification() {
    let tmp = TempDir::new("chdv5");
    let elf: Vec<u8> = b"\x7fELF-fake-ac2-chd-payload".repeat(100);
    let sha = platform::sha256_hex(&elf);
    let iso_bytes = build_synthetic_iso(&[
        ("SYSTEM.CNF", b"BOOT2 = cdrom0:\\SLUS_200.14;1\r\nVER = 1.00\r\n"),
        ("SLUS_200.14", &elf),
    ]);

    for codec in [b"zlib", b"zstd"] {
        let p = tmp
            .path()
            .join(format!("ac2_{}.chd", std::str::from_utf8(codec).unwrap()));
        fs::write(&p, build_chd_v5(&iso_bytes, 4096, 2048, codec, &[])).unwrap();
        let res = disc::check_disc(Some(&p), "PS2", Some("SLUS_200.14"), Some(&sha), &[]);
        assert_eq!(res.status, "verified", "codec={codec:?} msg={}", res.message);
        assert_eq!(res.boot.as_deref(), Some("SLUS_200.14"));
        assert_eq!(res.sha256.as_deref(), Some(sha.as_str()));
    }

    let n_sec = iso_bytes.len() / 2048;
    let pregap = 2usize;
    let mut cd_frames = vec![0u8; pregap * 2448];
    for s in 0..n_sec {
        let mut raw_sec = vec![0u8; 2352];
        raw_sec[..12].copy_from_slice(&SYNC);
        raw_sec[15] = 2;
        raw_sec[24..24 + 2048].copy_from_slice(&iso_bytes[s * 2048..(s + 1) * 2048]);
        cd_frames.extend_from_slice(&raw_sec);
        cd_frames.extend_from_slice(&[0u8; 96]);
    }
    let meta_str = format!(
        "TRACK:1 TYPE:MODE2_RAW SUBTYPE:NONE FRAMES:{} PREGAP:{pregap} PGTYPE:VMODE2 PGSUB:NONE POSTGAP:0\0",
        pregap + n_sec
    );

    for codec in [b"cdzl", b"cdzs"] {
        let p = tmp
            .path()
            .join(format!("ac2_{}.chd", std::str::from_utf8(codec).unwrap()));
        fs::write(
            &p,
            build_chd_v5(
                &cd_frames,
                4 * 2448,
                2448,
                codec,
                &[(b"CHT2", meta_str.as_bytes())],
            ),
        )
        .unwrap();
        let res = disc::check_disc(Some(&p), "PS2", Some("SLUS_200.14"), Some(&sha), &[]);
        assert_eq!(res.status, "verified", "codec={codec:?} msg={}", res.message);
        assert_eq!(res.boot.as_deref(), Some("SLUS_200.14"));
        assert_eq!(res.sha256.as_deref(), Some(sha.as_str()));
        let insp = disc::inspect_disc(&p).expect("inspect");
        assert_eq!(insp.platform.as_deref(), Some("PS2"));
        assert_eq!(insp.boot.as_deref(), Some("SLUS_200.14"));
        assert_eq!(insp.region.as_deref(), Some("NTSC-U"));
    }
}

#[test]
fn test_chd_v4_zlib_and_cdfl_flac_decoder() {
    let tmp = TempDir::new("chdv4");
    let iso_bytes = build_synthetic_iso(&[("SYSTEM.CNF", b"BOOT = cdrom:\\SCUS_941.82;1\r\n")]);
    let hunkbytes = 4096usize;
    let hunkcount = iso_bytes.len().div_ceil(hunkbytes);
    let mut padded = vec![0u8; hunkcount * hunkbytes];
    padded[..iso_bytes.len()].copy_from_slice(&iso_bytes);
    let data_offset = 108u64 + (hunkcount as u64) * 16 + 16;
    let mut blobs = Vec::new();
    let mut map_bytes = Vec::new();
    for i in 0..hunkcount {
        let raw = &padded[i * hunkbytes..(i + 1) * hunkbytes];
        if raw.iter().all(|&b| b == 0) {
            map_bytes.extend_from_slice(&0u64.to_be_bytes());
            map_bytes.extend_from_slice(&0u32.to_be_bytes());
            map_bytes.extend_from_slice(&0u16.to_be_bytes());
            map_bytes.push(0);
            map_bytes.push(3); // MINI
        } else {
            let comp = deflate_raw(raw);
            let off = data_offset + blobs.len() as u64;
            blobs.extend_from_slice(&comp);
            map_bytes.extend_from_slice(&off.to_be_bytes());
            map_bytes.extend_from_slice(&0u32.to_be_bytes());
            map_bytes.extend_from_slice(&(comp.len() as u16).to_be_bytes());
            map_bytes.push(((comp.len() >> 16) & 0xFF) as u8);
            map_bytes.push(1); // COMPRESSED
        }
    }
    let mut hdr = vec![0u8; 108];
    hdr[..8].copy_from_slice(b"MComprHD");
    hdr[8..12].copy_from_slice(&108u32.to_be_bytes());
    hdr[12..16].copy_from_slice(&4u32.to_be_bytes());
    hdr[20..24].copy_from_slice(&1u32.to_be_bytes()); // zlib
    hdr[24..28].copy_from_slice(&(hunkcount as u32).to_be_bytes());
    hdr[28..36].copy_from_slice(&(iso_bytes.len() as u64).to_be_bytes());
    hdr[44..48].copy_from_slice(&(hunkbytes as u32).to_be_bytes());
    let mut blob = Vec::new();
    blob.extend_from_slice(&hdr);
    blob.extend_from_slice(&map_bytes);
    blob.extend_from_slice(b"EndOfListCookie ");
    blob.extend_from_slice(&blobs);
    let chd_path = tmp.path().join("ac1_v4.chd");
    fs::write(&chd_path, blob).unwrap();
    let res = disc::check_disc(Some(&chd_path), "PS1", Some("SCUS_941.82"), None, &[]);
    assert_eq!(res.status, "verified", "{}", res.message);
    assert_eq!(res.boot.as_deref(), Some("SCUS_941.82"));

    // Raw FLAC frame (CONSTANT ch0=0x1234, ch1=-0x0102) inside cdfl hunk
    let mut bw = BitWriter::new();
    bw.write(0x3FFE, 14);
    bw.write(0, 1);
    bw.write(0, 1);
    bw.write(7, 4);
    bw.write(9, 4);
    bw.write(1, 4);
    bw.write(4, 3);
    bw.write(0, 1);
    bw.write(0, 8);
    bw.write(588 - 1, 16);
    bw.write(0, 8);
    bw.write(0, 1);
    bw.write(0, 6);
    bw.write(0, 1);
    bw.write(0x1234, 16);
    bw.write(0, 1);
    bw.write(0, 6);
    bw.write(0, 1);
    bw.write(0xFEFE, 16);
    let mut frame = bw.finish();
    frame.extend_from_slice(&[0, 0]);
    let hunk = disc::decompress_cdfl(&frame, 2448).expect("cdfl decode");
    assert_eq!(hunk.len(), 2448);
    assert_eq!(&hunk[..2352], &[0x12, 0x34, 0xFE, 0xFE].repeat(588)[..]);
}

#[test]
fn test_unified_settings_sync_compatibility_and_overrides() {
    let tmp = TempDir::new("settings");
    let launcher = NestLauncher::new(Some(tmp.path().to_path_buf())).unwrap();
    fs::create_dir_all(launcher.game_data_dir("ac2")).unwrap();
    let mut seed = BTreeMap::new();
    seed.insert("hud.radar.x".into(), "0.88".into());
    ini::write_settings(&launcher.game_settings_path("ac2"), &seed).unwrap();

    // Verify the exact set of unified Settings-screen keys (volume, sound output, resolution, aspect)
    let settings_unified: Vec<String> = ini::catalog_rows(&launcher.settings_catalog, platform::PLATFORM)
        .into_iter()
        .filter(|(_, r)| r.get("screen").is_none() && ini::is_unified_row(r))
        .map(|(k, _)| k)
        .collect();
    assert_eq!(
        settings_unified,
        vec!["aspect", "audio_mode", "master_volume", "resolution"]
    );

    // Non-unified settings (controls, keyboard, graphics, extra display/system) are rejected globally
    for (key, val) in [
        ("controller_layout", "classic_analog"),
        ("bind.keyboard.play.up", "I"),
        ("frame_rate", "120"),
        ("fullscreen", "on"),
        ("antialiasing", "smaa"),
        ("fps_counter", "on"),
    ] {
        assert_eq!(
            launcher
                .set_unified_setting(&json!({ "key": key, "value": val }))
                .unwrap_err()
                .status,
            400,
            "key {key} should be per-game only"
        );
    }

    launcher
        .set_unified_setting(&json!({ "key": "resolution", "value": "6x" }))
        .unwrap();
    launcher
        .set_unified_setting(&json!({ "key": "aspect", "value": "16:9" }))
        .unwrap();
    launcher
        .set_unified_setting(&json!({ "key": "master_volume", "value": "80" }))
        .unwrap();
    launcher
        .set_unified_setting(&json!({ "key": "audio_mode", "value": "hrtf" }))
        .unwrap();

    // Per-project controls & keybinds stay distinct and do not break unified mode
    let ac2_ctrl = launcher
        .set_game_setting(&json!({ "game": "ac2", "key": "controller_layout", "value": "classic_analog" }))
        .unwrap();
    assert_eq!(ac2_ctrl["settings"]["use_unified"], true);
    let ac2_key = launcher
        .set_game_setting(&json!({ "game": "ac2", "key": "bind.keyboard.play.up", "value": "I" }))
        .unwrap();
    assert_eq!(ac2_key["settings"]["use_unified"], true);
    let aa_ctrl = launcher
        .set_game_setting(&json!({ "game": "aa", "key": "controller_layout", "value": "modern" }))
        .unwrap();
    assert_eq!(aa_ctrl["settings"]["use_unified"], true);
    assert_eq!(
        launcher
            .set_game_setting(&json!({ "game": "aa", "key": "controller_layout", "value": "classic_analog" }))
            .unwrap_err()
            .status,
        400
    );

    let ac2_vals = ini::read_settings(&launcher.game_settings_path("ac2"));
    let aa_vals = ini::read_settings(&launcher.game_settings_path("aa"));
    assert_eq!(ac2_vals.get("resolution").map(String::as_str), Some("6x"));
    assert_eq!(aa_vals.get("resolution").map(String::as_str), Some("6x"));
    assert_eq!(ac2_vals.get("aspect").map(String::as_str), Some("16:9"));
    assert_eq!(aa_vals.get("aspect").map(String::as_str), Some("16:9"));
    assert_eq!(ac2_vals.get("master_volume").map(String::as_str), Some("80"));
    assert_eq!(aa_vals.get("master_volume").map(String::as_str), Some("80"));
    assert_eq!(ac2_vals.get("audio_mode").map(String::as_str), Some("hrtf"));
    assert_eq!(aa_vals.get("audio_mode").map(String::as_str), Some("hrtf"));
    assert_eq!(
        ac2_vals.get("controller_layout").map(String::as_str),
        Some("classic_analog")
    );
    assert_eq!(
        ac2_vals.get("bind.keyboard.play.up").map(String::as_str),
        Some("I")
    );
    assert_eq!(
        aa_vals.get("controller_layout").map(String::as_str),
        Some("modern")
    );
    assert!(!aa_vals.contains_key("bind.keyboard.play.up"));
    assert_eq!(
        ac2_vals.get("hud.radar.x").map(String::as_str),
        Some("0.88")
    );
    assert_eq!(
        ac2_vals.get("update_check").map(String::as_str),
        Some("off")
    );
    assert_eq!(
        aa_vals.get("update_check").map(String::as_str),
        Some("off")
    );

    // Overriding a unified setting per game switches that game to custom mode
    launcher
        .set_game_setting(&json!({ "game": "aa", "key": "resolution", "value": "2x" }))
        .unwrap();
    launcher
        .set_unified_setting(&json!({ "key": "resolution", "value": "4x" }))
        .unwrap();
    assert_eq!(
        ini::read_settings(&launcher.game_settings_path("ac2"))
            .get("resolution")
            .map(String::as_str),
        Some("4x")
    );
    assert_eq!(
        ini::read_settings(&launcher.game_settings_path("ac2"))
            .get("controller_layout")
            .map(String::as_str),
        Some("classic_analog")
    );
    assert_eq!(
        ini::read_settings(&launcher.game_settings_path("aa"))
            .get("resolution")
            .map(String::as_str),
        Some("2x")
    );

    // Re-syncing back to unified restores unified settings while keeping per-game controls intact
    launcher
        .set_game_settings_mode(&json!({ "game": "aa", "mode": "unified" }))
        .unwrap();
    let aa_resynced = ini::read_settings(&launcher.game_settings_path("aa"));
    assert_eq!(aa_resynced.get("resolution").map(String::as_str), Some("4x"));
    assert_eq!(aa_resynced.get("controller_layout").map(String::as_str), Some("modern"));

    // Resetting all unified settings clears only Settings-screen unified keys, keeping per-game controls and Mods
    launcher
        .set_unified_setting(&json!({ "key": "hd_textures", "value": "off" }))
        .unwrap();
    launcher
        .reset_unified_tab(&json!({ "tab": "unified" }))
        .unwrap();
    let ac2_after_reset = ini::read_settings(&launcher.game_settings_path("ac2"));
    assert!(!ac2_after_reset.contains_key("resolution"));
    assert!(!ac2_after_reset.contains_key("aspect"));
    assert!(!ac2_after_reset.contains_key("master_volume"));
    assert!(!ac2_after_reset.contains_key("audio_mode"));
    assert_eq!(ac2_after_reset.get("hd_textures").map(String::as_str), Some("off"));
    assert_eq!(ac2_after_reset.get("controller_layout").map(String::as_str), Some("classic_analog"));
    assert_eq!(ac2_after_reset.get("bind.keyboard.play.up").map(String::as_str), Some("I"));

    // Resetting a per-game controls tab leaves unified mode intact
    let after_ctrl_reset = launcher
        .reset_game_tab(&json!({ "game": "ac2", "tab": "controls" }))
        .unwrap();
    assert_eq!(after_ctrl_reset["settings"]["use_unified"], true);
    assert!(!ini::read_settings(&launcher.game_settings_path("ac2")).contains_key("controller_layout"));

    assert!(!launcher.start_fullscreen());

    let phobos_mc = launcher.game_data_dir("ac2").join("memcard");
    fs::create_dir_all(&phobos_mc).unwrap();
    launcher.sync_all_games().unwrap();
    assert_eq!(
        ini::read_settings(&launcher.game_settings_path("aa"))
            .get("ac2_save_dir")
            .map(String::as_str),
        Some(phobos_mc.to_string_lossy().as_ref())
    );

    // AC3 and Silent Line share the unified Layered install & data directory
    assert_eq!(launcher.game_root("ac3"), launcher.game_root("sl"));
    assert_eq!(launcher.game_data_dir("ac3"), launcher.game_data_dir("sl"));
    assert_eq!(
        launcher.titles_by_id["ac3"]["release"]["github"].as_str(),
        Some("Zexyen/Layered")
    );
    assert_eq!(
        launcher.titles_by_id["sl"]["release"]["github"].as_str(),
        Some("Zexyen/Layered")
    );
    assert_eq!(launcher.titles_by_id["ac3"]["launch_title"].as_str(), Some("ac3"));
    assert_eq!(launcher.titles_by_id["sl"]["launch_title"].as_str(), Some("ac3sl"));
    assert_eq!(launcher.titles_by_id["ac3"]["status"].as_str(), Some("playable"));
    assert_eq!(launcher.titles_by_id["sl"]["status"].as_str(), Some("playable"));
    assert_eq!(
        launcher.titles_by_id["ac3"]["supported_controller_layouts"],
        json!(["classic", "classic_analog", "modern"])
    );
    assert_eq!(
        launcher.titles_by_id["sl"]["supported_controller_layouts"],
        json!(["classic", "classic_analog", "modern"])
    );
    assert_eq!(
        launcher.titles_by_id["ac3"]["supported_audio_modes"],
        json!(["stereo", "hrtf"])
    );
    assert_eq!(
        launcher.titles_by_id["sl"]["supported_audio_modes"],
        json!(["stereo", "hrtf"])
    );

    // AC4/FA (LYNX) launch separately with distinct install & data dirs
    assert_ne!(launcher.game_root("ac4"), launcher.game_root("fa"));
    assert_ne!(launcher.game_data_dir("ac4"), launcher.game_data_dir("fa"));
    for (gid, code, repo) in [
        ("ac4", "LYNX", "Zexyen/Lynx"),
        ("fa", "LYNX", "Zexyen/Lynx"),
    ] {
        let t = &launcher.titles_by_id[gid];
        assert_eq!(t["code"].as_str(), Some(code), "{gid}");
        assert_eq!(t["plat"].as_str(), Some("PS3"), "{gid}");
        assert_eq!(t["status"].as_str(), Some("dev"), "{gid}");
        assert_eq!(t["release"]["github"].as_str(), Some(repo), "{gid}");
        assert!(t["launch_title"].is_null(), "{gid} should launch separately");
    }
}

#[test]
fn test_release_selection_and_safe_archive_checks() {
    let fake_releases = vec![json!({
        "tag_name": "v0.1.8",
        "name": "Phobos v0.1.8",
        "draft": false,
        "prerelease": false,
        "html_url": "https://github.com/Zexyen/Phobos/releases/tag/v0.1.8",
        "body": "- Native 4K\n- HDR10",
        "assets": [{
            "name": "AC2-PC-0.1.8-linux-x64.tar.gz",
            "browser_download_url": "https://github.com/Zexyen/Phobos/releases/download/v0.1.8/AC2-PC-0.1.8-linux-x64.tar.gz",
            "url": "https://api.github.com/repos/Zexyen/Phobos/releases/assets/1",
            "size": 1234,
            "digest": format!("sha256:{}", "a".repeat(64)),
        }]
    })];
    let picked = releases::select_release(&fake_releases, "", "AC2-PC", "linux");
    assert!(picked.update_available);
    let rel = picked.release.expect("selected release");
    assert_eq!(
        rel.asset_name.as_deref(),
        Some("AC2-PC-0.1.8-linux-x64.tar.gz")
    );
    assert_eq!(rel.version, "0.1.8");
    assert!(releases::is_safe_archive_member("AC2-PC-0.1.8/ac2"));
    assert!(!releases::is_safe_archive_member("../evil"));
    assert!(!releases::is_safe_archive_member("/etc/passwd"));

    // Layered v0.1 release selection on Linux and Windows
    let layered_releases = vec![json!({
        "tag_name": "v0.1",
        "name": "Layered v0.1",
        "draft": false,
        "prerelease": false,
        "html_url": "https://github.com/Zexyen/Layered/releases/tag/v0.1",
        "body": "First release of Layered.",
        "assets": [
            {
                "name": "Layered-PC-0.1-linux-x64.AppImage",
                "browser_download_url": "https://github.com/Zexyen/Layered/releases/download/v0.1/Layered-PC-0.1-linux-x64.AppImage",
                "url": "https://api.github.com/repos/Zexyen/Layered/releases/assets/913773087",
                "size": 74258936,
                "digest": "sha256:c7813a5873ccd281ee43df0ba9a9ac7fb2fe707976bb7c9156d80769ccd285dd",
            },
            {
                "name": "Layered-PC-0.1-linux-x64.tar.gz",
                "browser_download_url": "https://github.com/Zexyen/Layered/releases/download/v0.1/Layered-PC-0.1-linux-x64.tar.gz",
                "url": "https://api.github.com/repos/Zexyen/Layered/releases/assets/913773077",
                "size": 84734741,
                "digest": "sha256:a72198550030612b2c2ad15d6d275900a1e90863db86f6d4d216be8b646ca121",
            },
            {
                "name": "Layered-PC-0.1-windows-x64.zip",
                "browser_download_url": "https://github.com/Zexyen/Layered/releases/download/v0.1/Layered-PC-0.1-windows-x64.zip",
                "url": "https://api.github.com/repos/Zexyen/Layered/releases/assets/913773092",
                "size": 84982011,
                "digest": "sha256:3ccd14fd9ba43f75983b0b227e9584fc3926736df89bc6baeba5112d1026729e",
            },
            {
                "name": "SHA256SUMS.txt",
                "browser_download_url": "https://github.com/Zexyen/Layered/releases/download/v0.1/SHA256SUMS.txt",
                "url": "https://api.github.com/repos/Zexyen/Layered/releases/assets/913773088",
                "size": 295,
            }
        ]
    })];
    let linux_new = releases::select_release(&layered_releases, "", "Layered-PC", "linux");
    assert!(linux_new.update_available);
    let linux_rel = linux_new.release.expect("layered linux release");
    assert_eq!(linux_rel.asset_name.as_deref(), Some("Layered-PC-0.1-linux-x64.tar.gz"));
    assert_eq!(linux_rel.version, "0.1");
    let linux_cur = releases::select_release(&layered_releases, "0.1", "Layered-PC", "linux");
    assert!(!linux_cur.update_available);

    let win_new = releases::select_release(&layered_releases, "", "Layered-PC", "windows");
    assert!(win_new.update_available);
    let win_rel = win_new.release.expect("layered windows release");
    assert_eq!(win_rel.asset_name.as_deref(), Some("Layered-PC-0.1-windows-x64.zip"));
    assert_eq!(win_rel.version, "0.1");
    let win_cur = releases::select_release(&layered_releases, "0.1", "Layered-PC", "windows");
    assert!(!win_cur.update_available);
}

#[test]
fn test_api_state_covers_and_music() {
    let tmp = TempDir::new("api");
    let launcher = NestLauncher::new(Some(tmp.path().to_path_buf())).unwrap();
    fs::write(launcher.covers_dir.join("ac2.png"), b"\x89PNG\r\n\x1a\nFAKEPNG").unwrap();

    let state = api::dispatch(&launcher, "state", &json!({})).unwrap();
    let titles = state["titles"].as_array().unwrap();
    assert_eq!(titles.len(), 16);
    assert_eq!(state["eras"].as_array().unwrap().len(), 6);
    assert_eq!(state["summary"]["playable"], 6);
    assert_eq!(titles.iter().find(|t| t["id"] == "ac2").unwrap()["has_custom_cover"], false);
    assert_eq!(api::dispatch(&launcher, "nope", &json!({})).unwrap_err().status, 404);

    let all = ["ac1", "pp", "moa", "ac2", "aa", "ac3", "sl", "nx", "nxr", "nb", "ff", "lr", "ac4", "fa", "ac5", "vd"];
    for gid in all {
        let entry = titles.iter().find(|t| t["id"] == gid).unwrap();
        assert!(entry["music_url"].as_str().is_some(), "{gid}");
        // All 16 embedded preview tracks are Ogg.
        assert!(api::music_bytes(&launcher, gid).unwrap().starts_with(b"OggS"), "{gid}");
    }

    // Override cover in data_dir/covers wins; the other 15 titles use bundled WebP covers.
    assert_eq!(api::cover_bytes(&launcher, "ac2").unwrap(), b"\x89PNG\r\n\x1a\nFAKEPNG");
    for gid in all.iter().filter(|g| **g != "ac2") {
        let entry = titles.iter().find(|t| t["id"] == *gid).unwrap();
        assert!(entry["cover_url"].as_str().is_some(), "{gid}");
        let img = api::cover_bytes(&launcher, gid).unwrap();
        assert!(img.starts_with(b"RIFF") && &img[8..12] == b"WEBP", "{gid}");
    }

    // Every title carries its project icon.
    for (gid, expected_key) in [
        ("ac1", "undercity-icon"),
        ("pp", "catacomb-icon"),
        ("moa", "coliseum-icon"),
        ("ac2", "phobos-icon"),
        ("aa", "deimos-icon"),
        ("ac3", "layered-icon"),
        ("sl", "layered-icon"),
        ("nx", "open-sky-icon"),
        ("nxr", "open-sky-icon"),
        ("nb", "open-sky-icon"),
        ("ff", "circuit-icon"),
        ("lr", "open-sky-icon"),
        ("ac4", "lynx-icon"),
        ("fa", "lynx-icon"),
        ("ac5", "venide-icon"),
        ("vd", "venide-icon"),
    ] {
        let entry = titles.iter().find(|t| t["id"] == gid).unwrap();
        let icon = entry["icon"].as_str().expect(gid);
        let (key, bytes) = assets::bundled_icon(icon).expect(gid);
        assert_eq!(key, expected_key, "{gid}");
        assert!(bytes.starts_with(b"\x89PNG"), "{gid}");
    }

    // Custom music override takes precedence.
    fs::write(launcher.music_dir.join("ac2.ogg"), b"OggS-CUSTOM-AC2").unwrap();
    assert_eq!(api::music_bytes(&launcher, "ac2").unwrap(), b"OggS-CUSTOM-AC2");
    assert!(api::music_bytes(&launcher, "nonexistent").is_none());
}

#[test]
fn test_initial_window_size_aspect_ratios() {
    assert_eq!(platform::initial_window_size(Some((1920, 1080))), (1600, 900));
    assert_eq!(platform::initial_window_size(Some((1920, 1200))), (1600, 1000));
    assert_eq!(platform::initial_window_size(Some((2560, 1600))), (1600, 1000));
    assert_eq!(platform::initial_window_size(Some((1280, 800))), (1280, 800));
    let uw21 = platform::initial_window_size(Some((3440, 1440)));
    assert!(((uw21.0 as f64 / uw21.1 as f64) - (3440.0 / 1440.0)).abs() < 0.01);
    assert_eq!(uw21.1, 900);
    let uw32 = platform::initial_window_size(Some((5120, 1440)));
    assert!(((uw32.0 as f64 / uw32.1 as f64) - (5120.0 / 1440.0)).abs() < 0.01);
    assert_eq!(uw32.1, 900);
}

#[test]
fn test_play_game_api_launches_detached() {
    let tmp = TempDir::new("play");
    let launcher = NestLauncher::new(Some(tmp.path().to_path_buf())).unwrap();
    let bin_dir = launcher.game_bin_dir("aa");
    fs::create_dir_all(&bin_dir).unwrap();
    let exe_path = bin_dir.join("ac2aa");
    let marker = tmp.path().join("launched.txt");
    let script = format!(
        "#!/bin/sh\necho \"$@\" > \"{}\"\necho \"NO_L=$PS2HOST_NO_LAUNCHER RECOMP=$RECOMPLAUNCHER APPDIR=$APPDIR\" >> \"{}\"\n",
        marker.display(),
        marker.display()
    );
    fs::write(&exe_path, script).unwrap();
    platform::set_executable(&exe_path);
    assert_eq!(launcher.find_game_exe("aa").as_deref(), Some(exe_path.as_path()));

    let disc_path = tmp.path().join("aa.iso");
    fs::write(&disc_path, b"fake").unwrap();
    let verified = DiscCheck {
        path: Some(disc_path.to_string_lossy().into_owned()),
        status: "verified".into(),
        size: Some(4),
        boot: Some("SLUS_202.49".into()),
        region: Some("NTSC-U".into()),
        sha256: None,
        message: "ok".into(),
    };
    launcher.seed_verified_disc_for_test("aa", &disc_path, verified);

    let data = api::dispatch(&launcher, "game/play", &json!({"game": "aa"})).unwrap();
    assert_eq!(data["ok"], true);
    assert_eq!(data["closing"], true);

    let deadline = Instant::now() + Duration::from_secs(2);
    while !marker.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(25));
    }
    let contents = fs::read_to_string(&marker).expect("launched.txt created");
    assert!(contents.contains("--no-launcher"), "{contents}");
    assert!(contents.contains("--game"), "{contents}");
    assert!(contents.contains("--data"), "{contents}");
    assert!(contents.contains("NO_L=1 RECOMP=1 APPDIR="), "{contents}");
}

#[test]
fn test_layered_shared_install_settings_and_launch() {
    let tmp = TempDir::new("layered");
    let launcher = NestLauncher::new(Some(tmp.path().to_path_buf())).unwrap();

    // Audio mode adaptation + per-game controller layout validation + per-game purge keys
    launcher
        .set_unified_setting(&json!({ "key": "audio_mode", "value": "surround_51" }))
        .unwrap();
    assert_eq!(
        launcher
            .set_unified_setting(&json!({ "key": "controller_layout", "value": "modern" }))
            .unwrap_err()
            .status,
        400
    );
    let vals = ini::read_settings(&launcher.game_settings_path("ac3"));
    assert_eq!(vals.get("audio_mode").map(String::as_str), Some("stereo"));
    assert!(!vals.contains_key("controller_layout"));
    assert_eq!(
        ini::read_settings(&launcher.game_settings_path("ac2"))
            .get("audio_mode")
            .map(String::as_str),
        Some("surround_51")
    );
    launcher
        .set_unified_setting(&json!({ "key": "audio_mode", "value": "hrtf" }))
        .unwrap();
    assert_eq!(
        ini::read_settings(&launcher.game_settings_path("sl"))
            .get("audio_mode")
            .map(String::as_str),
        Some("hrtf")
    );
    assert_eq!(
        launcher
            .set_game_setting(&json!({ "game": "ac3", "key": "audio_mode", "value": "surround_51" }))
            .unwrap_err()
            .status,
        400
    );

    // The controller layouts and Invert look Y, shared by Layered's two games
    for (game, key, value) in [
        ("ac3", "controller_layout", "classic_analog"),
        ("sl", "controller_layout", "modern"),
        ("ac3", "invert_look_y", "on"),
    ] {
        launcher
            .set_game_setting(&json!({ "game": game, "key": key, "value": value }))
            .unwrap();
        for id in ["ac3", "sl"] {
            assert_eq!(
                ini::read_settings(&launcher.game_settings_path(id)).get(key).map(String::as_str),
                Some(value)
            );
        }
    }

    // AC2/AA-only gameplay bindings are rejected for Layered; Layered's game.* keys work
    for unsupported_key in ["bind.keyboard.play.up", "bind.keyboard.play.r1"] {
        assert_eq!(
            launcher
                .set_game_setting(&json!({ "game": "ac3", "key": unsupported_key, "value": "I" }))
                .unwrap_err()
                .status,
            400,
            "ac3 should reject {unsupported_key}"
        );
        assert_eq!(
            launcher
                .set_game_setting(&json!({ "game": "sl", "key": unsupported_key, "value": "I" }))
                .unwrap_err()
                .status,
            400,
            "sl should reject {unsupported_key}"
        );
    }
    assert_eq!(
        launcher
            .set_game_setting(&json!({ "game": "ac2", "key": "bind.keyboard.game.purge_weapon", "value": "P" }))
            .unwrap_err()
            .status,
        400
    );
    launcher
        .set_game_setting(&json!({ "game": "ac3", "key": "bind.keyboard.game.up", "value": "W" }))
        .unwrap();
    assert_eq!(
        ini::read_settings(&launcher.game_settings_path("sl"))
            .get("bind.keyboard.game.up")
            .map(String::as_str),
        Some("W")
    );
    launcher
        .set_game_setting(&json!({ "game": "ac3", "key": "bind.keyboard.game.up", "value": null }))
        .unwrap();

    // Per-game purge key does not break unified mode and survives unified sync
    let after_purge = launcher
        .set_game_setting(&json!({
            "game": "ac3",
            "key": "bind.keyboard.game.purge_weapon",
            "value": "P"
        }))
        .unwrap();
    assert_eq!(after_purge["settings"]["use_unified"], true);
    launcher
        .set_unified_setting(&json!({ "key": "resolution", "value": "3x" }))
        .unwrap();
    let synced_vals = ini::read_settings(&launcher.game_settings_path("sl"));
    assert_eq!(synced_vals.get("resolution").map(String::as_str), Some("3x"));
    assert_eq!(
        synced_vals.get("bind.keyboard.game.purge_weapon").map(String::as_str),
        Some("P")
    );

    // Shared use_unified_settings across ac3 and sl
    launcher
        .set_game_setting(&json!({ "game": "ac3", "key": "resolution", "value": "2x" }))
        .unwrap();
    launcher
        .set_unified_setting(&json!({ "key": "resolution", "value": "5x" }))
        .unwrap();
    assert_eq!(
        ini::read_settings(&launcher.game_settings_path("sl"))
            .get("resolution")
            .map(String::as_str),
        Some("2x")
    );

    // Seed verified discs for both AC3 and Silent Line, ensure disc_ac3/disc_ac3sl stay distinct
    let ac3_disc = tmp.path().join("ac3.iso");
    let sl_disc = tmp.path().join("sl.iso");
    fs::write(&ac3_disc, b"ac3").unwrap();
    fs::write(&sl_disc, b"sl").unwrap();
    launcher.seed_verified_disc_for_test(
        "ac3",
        &ac3_disc,
        DiscCheck {
            path: Some(ac3_disc.to_string_lossy().into_owned()),
            status: "verified".into(),
            size: Some(3),
            boot: Some("SLUS_204.35".into()),
            region: Some("NTSC-U".into()),
            sha256: None,
            message: "ok".into(),
        },
    );
    launcher.seed_verified_disc_for_test(
        "sl",
        &sl_disc,
        DiscCheck {
            path: Some(sl_disc.to_string_lossy().into_owned()),
            status: "verified".into(),
            size: Some(2),
            boot: Some("SLUS_206.44".into()),
            region: Some("NTSC-U".into()),
            sha256: None,
            message: "ok".into(),
        },
    );

    // Re-syncing sl back to unified restores resolution and keeps disc_ac3, disc_ac3sl, purge key
    launcher
        .set_game_settings_mode(&json!({ "game": "sl", "mode": "unified" }))
        .unwrap();
    let resynced = ini::read_settings(&launcher.game_settings_path("ac3"));
    assert_eq!(resynced.get("resolution").map(String::as_str), Some("5x"));
    assert_eq!(
        resynced.get("disc_ac3").map(String::as_str),
        Some(ac3_disc.to_string_lossy().as_ref())
    );
    assert_eq!(
        resynced.get("disc_ac3sl").map(String::as_str),
        Some(sl_disc.to_string_lossy().as_ref())
    );
    assert_eq!(
        resynced.get("bind.keyboard.game.purge_weapon").map(String::as_str),
        Some("P")
    );
    assert!(!resynced.contains_key("disc"));

    // Shared exe_override
    let custom_exe = tmp.path().join("custom-layered");
    fs::write(&custom_exe, "#!/bin/sh\nexit 0\n").unwrap();
    platform::set_executable(&custom_exe);
    api::dispatch(
        &launcher,
        "game/exe",
        &json!({ "game": "ac3", "path": custom_exe.to_string_lossy() }),
    )
    .unwrap();
    assert_eq!(launcher.find_game_exe("sl").as_deref(), Some(custom_exe.as_path()));
    api::dispatch(&launcher, "game/exe", &json!({ "game": "sl", "path": "" })).unwrap();
    assert!(launcher.find_game_exe("ac3").is_none());

    // Direct launch for both ac3 and sl (only --no-launcher, --title, --disc, --data)
    let bin_dir = launcher.game_bin_dir("ac3");
    fs::create_dir_all(&bin_dir).unwrap();
    let exe_path = bin_dir.join("layered");
    let marker = tmp.path().join("layered_args.txt");
    let hold = tmp.path().join("layered_hold");
    let script = format!(
        "#!/bin/sh\necho \"$@\" > \"{}\"\nif [ -f \"{}\" ]; then\n  while [ -f \"{}\" ]; do sleep 0.05; done\nfi\n",
        marker.display(),
        hold.display(),
        hold.display()
    );
    fs::write(&exe_path, script).unwrap();
    platform::set_executable(&exe_path);
    assert_eq!(launcher.find_game_exe("sl").as_deref(), Some(exe_path.as_path()));

    let wait_for_marker = |expected_title: &str| {
        let deadline = Instant::now() + Duration::from_secs(2);
        while !marker.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let args = fs::read_to_string(&marker).expect("layered_args.txt created");
        assert!(args.contains("--no-launcher"), "{args}");
        assert!(args.contains(&format!("--title {expected_title}")), "{args}");
        assert!(args.contains("--disc "), "{args}");
        assert!(args.contains("--data "), "{args}");
        assert!(!args.contains("--memcard"), "{args}");
        assert!(!args.contains("--window"), "{args}");
        assert!(!args.contains("--gpu"), "{args}");
        assert!(!args.contains("--audio"), "{args}");
    };

    api::dispatch(&launcher, "game/play", &json!({ "game": "ac3" })).unwrap();
    wait_for_marker("ac3");
    // Wait briefly for the short-lived ac3 script to exit before launching sl
    let exit_deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < exit_deadline {
        let sl_state = api::dispatch(&launcher, "state", &json!({})).unwrap();
        let sl = sl_state["titles"].as_array().unwrap().iter().find(|t| t["id"] == "sl").unwrap();
        if sl["ready"] == true {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = fs::remove_file(&marker);

    api::dispatch(&launcher, "game/play", &json!({ "game": "sl" })).unwrap();
    wait_for_marker("ac3sl");
    let post_launch_ini = ini::read_settings(&launcher.game_settings_path("ac3"));
    assert_eq!(
        post_launch_ini.get("disc_ac3").map(String::as_str),
        Some(ac3_disc.to_string_lossy().as_ref())
    );
    assert_eq!(
        post_launch_ini.get("disc_ac3sl").map(String::as_str),
        Some(sl_disc.to_string_lossy().as_ref())
    );
    assert!(!post_launch_ini.contains_key("disc"));
    let exit_deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < exit_deadline {
        let st = api::dispatch(&launcher, "state", &json!({})).unwrap();
        let ac3 = st["titles"].as_array().unwrap().iter().find(|t| t["id"] == "ac3").unwrap();
        if ac3["ready"] == true {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    // Running-sibling lock: while ac3 runs, sl is locked across play, settings, install, clear-cache
    fs::write(&hold, b"1").unwrap();
    let _ = fs::remove_file(&marker);
    api::dispatch(&launcher, "game/play", &json!({ "game": "ac3" })).unwrap();
    wait_for_marker("ac3");

    let st = api::dispatch(&launcher, "state", &json!({})).unwrap();
    let sl = st["titles"].as_array().unwrap().iter().find(|t| t["id"] == "sl").unwrap();
    assert_eq!(sl["settings"]["locked"], true);
    assert_eq!(sl["ready"], false);
    assert_eq!(sl["running"], false);

    assert_eq!(
        api::dispatch(&launcher, "game/play", &json!({ "game": "sl" }))
            .unwrap_err()
            .status,
        409
    );
    assert_eq!(
        api::dispatch(
            &launcher,
            "game/settings",
            &json!({ "game": "sl", "key": "resolution", "value": "2x" })
        )
        .unwrap_err()
        .status,
        409
    );
    assert_eq!(
        api::dispatch(&launcher, "game/install", &json!({ "game": "sl" }))
            .unwrap_err()
            .status,
        409
    );
    assert_eq!(
        api::dispatch(&launcher, "game/clear-cache", &json!({ "game": "sl" }))
            .unwrap_err()
            .status,
        409
    );

    let _ = fs::remove_file(&hold);
    let stop_deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < stop_deadline {
        let st = api::dispatch(&launcher, "state", &json!({})).unwrap();
        let ac3 = st["titles"].as_array().unwrap().iter().find(|t| t["id"] == "ac3").unwrap();
        if ac3["running"] == false {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn test_self_update_package_extract_and_replace() {
    use crate::selfupdate::{extract_binary, replace_binary};
    let bin = b"\x7fELF new nest binary".to_vec();

    // tar.gz as built by scripts/build_releases.py: NEST-<v>-linux-x64/nest
    let mut tgz = Vec::new();
    {
        let gz = flate2::write::GzEncoder::new(&mut tgz, Compression::fast());
        let mut tb = tar::Builder::new(gz);
        for (name, data) in [("NEST-9.9.9-linux-x64/README.md", &b"readme"[..]), ("NEST-9.9.9-linux-x64/nest", &bin[..])] {
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(0o755);
            h.set_cksum();
            tb.append_data(&mut h, name, data).unwrap();
        }
        tb.into_inner().unwrap().finish().unwrap();
    }
    assert_eq!(extract_binary("NEST-9.9.9-linux-x64.tar.gz", &tgz).unwrap(), bin);

    // Windows zip: NEST-<v>-windows-x64/nest.exe
    let mut zbuf = std::io::Cursor::new(Vec::new());
    {
        let mut zw = zip::ZipWriter::new(&mut zbuf);
        let opts = zip::write::SimpleFileOptions::default();
        zw.start_file("NEST-9.9.9-windows-x64/LICENSE", opts).unwrap();
        zw.write_all(b"mit").unwrap();
        zw.start_file("NEST-9.9.9-windows-x64/nest.exe", opts).unwrap();
        zw.write_all(&bin).unwrap();
        zw.finish().unwrap();
    }
    assert_eq!(extract_binary("NEST-9.9.9-windows-x64.zip", zbuf.get_ref()).unwrap(), bin);
    assert_eq!(extract_binary("NEST-9.9.9-linux-x64.AppImage", &bin).unwrap(), bin);
    assert!(extract_binary("NEST-9.9.9-linux-x64.tar.gz", &[]).is_err());

    let tmp = TempDir::new("selfupd");
    let target = tmp.path.join("nest");
    fs::write(&target, b"old").unwrap();
    replace_binary(&target, &bin).unwrap();
    assert_eq!(fs::read(&target).unwrap(), bin);
    assert!(!tmp.path.join("nest.update.tmp").exists());

    // The AppImage pseudo-platform only matches the AppImage asset.
    let rels = vec![json!({
        "tag_name": "v9.9.9", "draft": false, "prerelease": false,
        "assets": [
            {"name": "NEST-9.9.9-linux-x64.tar.gz", "browser_download_url": "https://x/t", "size": 1},
            {"name": "NEST-9.9.9-linux-x64.AppImage", "browser_download_url": "https://x/a", "size": 2},
        ]
    })];
    let picked = releases::select_release(&rels, "0.2.0", "NEST", "linux-appimage");
    assert!(picked.update_available);
    assert_eq!(picked.release.unwrap().asset_name.as_deref(), Some("NEST-9.9.9-linux-x64.AppImage"));
    let picked = releases::select_release(&rels, "9.9.9", "NEST", "linux");
    assert!(!picked.update_available);
}

/// Round-trips a disc through a real `chdman` (set `CHDMAN`; skipped otherwise). The other CHD
/// tests use images NEST builds itself, which can't catch differences from chdman's own output.
#[test]
fn test_real_chdman_images() {
    let Ok(chdman) = std::env::var("CHDMAN") else { return };
    let tmp = TempDir::new("chdman");
    let elf: Vec<u8> = b"\x7fELF-fake-ac2-chd-payload".repeat(100);
    let sha = platform::sha256_hex(&elf);
    // Mixed content so chdman picks different codecs (and raw/self hunks) across the image.
    let mut filler = Vec::new();
    let mut x: u32 = 1;
    for i in 0..(24 << 20) {
        x = x.wrapping_mul(1664525).wrapping_add(1013904223);
        filler.push(match (i >> 16) % 4 {
            0 => 0,
            1 => (x >> 24) as u8,
            2 => b"ARMORED CORE "[i % 13],
            _ => ((i as f32 / 40.0).sin() * 90.0) as i8 as u8,
        });
    }
    let iso = build_synthetic_iso(&[
        ("SYSTEM.CNF", b"BOOT2 = cdrom0:\\SLUS_200.14;1\r\nVER = 1.00\r\n"),
        ("SLUS_200.14", &elf),
        ("DATA.BIN", &filler),
    ]);
    let iso_path = tmp.path().join("ac2.iso");
    fs::write(&iso_path, &iso).unwrap();
    // A raw MODE2 bin/cue of the same data for createcd.
    let mut bin = Vec::new();
    for s in iso.chunks(2048) {
        let mut raw = vec![0u8; 2352];
        raw[..12].copy_from_slice(&SYNC);
        raw[15] = 2;
        raw[24..24 + s.len()].copy_from_slice(s);
        bin.extend_from_slice(&raw);
    }
    fs::write(tmp.path().join("ac2.bin"), &bin).unwrap();
    let cue = tmp.path().join("ac2.cue");
    fs::write(&cue, "FILE \"ac2.bin\" BINARY\n  TRACK 01 MODE2/2352\n    INDEX 01 00:00:00\n").unwrap();

    let cases: &[(&str, &Path, &[&str])] = &[
        ("dvd-default", &iso_path, &["createdvd"]),
        ("dvd-zstd", &iso_path, &["createdvd", "-c", "zstd"]),
        ("dvd-flac", &iso_path, &["createdvd", "-c", "lzma,zlib,huff,flac"]),
        ("dvd-none", &iso_path, &["createdvd", "-c", "none"]),
        ("dvd-hs2048", &iso_path, &["createdvd", "-hs", "2048"]),
        ("raw-default", &iso_path, &["createraw", "-hs", "4096", "-us", "2048"]),
        ("cd-default", &cue, &["createcd"]),
        ("cd-zstd", &cue, &["createcd", "-c", "cdzs,cdzl,cdfl"]),
        ("cd-none", &cue, &["createcd", "-c", "none"]),
    ];
    let mut failed = Vec::new();
    for (name, input, args) in cases {
        let out = tmp.path().join(format!("{name}.chd"));
        let st = Command::new(&chdman)
            .args(*args)
            .arg("-i")
            .arg(input)
            .arg("-o")
            .arg(&out)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(st.success(), "chdman {name} failed");
        let res = disc::check_disc(Some(&out), "PS2", Some("SLUS_200.14"), Some(&sha), &[]);
        if res.status != "verified" {
            failed.push(format!("{name}: {} {}", res.status, res.message));
            continue;
        }
        // The whole image must read back byte for byte, not just the boot file.
        let mut s = disc::open_image(&out).unwrap();
        let mut back = Vec::new();
        std::io::Read::read_to_end(&mut s, &mut back).unwrap();
        if back.get(..iso.len()) != Some(&iso[..]) {
            failed.push(format!("{name}: data mismatch ({} bytes read)", back.len()));
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

/// A program that writes its arguments to a file, one on each line.
fn fake_port(path: &Path, marker: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let out = marker.display();
    fs::write(path, format!("#!/bin/sh\nfor a in \"$@\"; do echo \"$a\"; done > \"{out}.tmp\"\nmv \"{out}.tmp\" \"{out}\"\n")).unwrap();
    platform::set_executable(path);
}

/// Launches a game and returns the arguments its port got.
fn launched_args(launcher: &std::sync::Arc<NestLauncher>, game: &str, marker: &Path) -> Vec<String> {
    let _ = fs::remove_file(marker);
    // the port of the launch before can take a moment to exit
    let deadline = Instant::now() + Duration::from_secs(5);
    while let Err(e) = api::dispatch(launcher, "game/play", &json!({ "game": game })) {
        assert!(e.message.contains("already running") && Instant::now() < deadline, "{game}: {}", e.message);
        std::thread::sleep(Duration::from_millis(20));
    }
    while !marker.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    fs::read_to_string(marker).expect(game).lines().map(String::from).collect()
}

fn verified_disc(launcher: &NestLauncher, game: &str, path: &Path) {
    fs::write(path, game).unwrap();
    let info = DiscCheck {
        path: Some(path.to_string_lossy().into_owned()),
        status: "verified".into(),
        size: None,
        boot: None,
        region: None,
        sha256: None,
        message: "ok".into(),
    };
    launcher.seed_verified_disc_for_test(game, path, info);
}

#[test]
fn test_venide_does_its_own_setup() {
    let tmp = TempDir::new("venide");
    let launcher = NestLauncher::new(Some(tmp.path().to_path_buf())).unwrap();
    let marker = tmp.path().join("args.txt");
    let bin = launcher.game_bin_dir("ac5");
    assert_eq!(bin, launcher.game_bin_dir("vd"));
    fake_port(&bin.join("Venide-PC-linux-x64.AppImage"), &marker);

    // ACV has its files, and Verdict Day still misses its title update
    for file in ["assets/default.xex", "assets/default.xexp", "acvd/assets/default.xex"] {
        let path = bin.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"x").unwrap();
    }
    assert_eq!(launcher.game_disc("ac5").unwrap().status, "verified");
    assert_eq!(launcher.game_disc("vd").unwrap().status, "first_run");
    assert_eq!(launched_args(&launcher, "ac5", &marker), ["--acv"]);
    assert!(launched_args(&launcher, "vd", &marker).is_empty());
    fs::write(bin.join("acvd/assets/default.xexp"), b"x").unwrap();
    assert_eq!(launched_args(&launcher, "vd", &marker), ["--acvd"]);

    // It has its own settings and asks for its discs itself
    launcher.sync_all_games().unwrap();
    assert!(!launcher.game_settings_path("ac5").exists());
    for path in ["game/disc", "game/disc/browse"] {
        assert_eq!(api::dispatch(&launcher, path, &json!({ "game": "vd", "path": "/x.iso" })).unwrap_err().status, 400);
    }
}

#[test]
fn test_open_sky_and_circuit_launch_and_settings() {
    let tmp = TempDir::new("opensky");
    let launcher = NestLauncher::new(Some(tmp.path().to_path_buf())).unwrap();
    let marker = tmp.path().join("args.txt");

    // as the files of Open Sky v0.1 are named
    let name = launcher.titles_by_id["nx"]["release"]["name"].as_str().unwrap();
    assert_eq!(releases::preferred_asset_names(name, "v0.1", "linux")[0], "Open-Sky-0.1-linux-x64.tar.gz");

    fake_port(&launcher.game_bin_dir("nx").join("open-sky"), &marker);
    let data = launcher.game_data_dir("nx").to_string_lossy().into_owned();
    for game in ["nx", "nxr", "nb", "lr"] {
        // a space, as the names of disc dumps have them
        let disc = tmp.path().join(format!("Armored Core {game}.iso"));
        verified_disc(&launcher, game, &disc);
        let args = launched_args(&launcher, game, &marker);
        assert_eq!(args[..4], ["--disc", &*disc.to_string_lossy(), "--data", &data], "{game}");
        assert!(args.iter().any(|a| a == "--window"), "{game}");
    }

    fake_port(&launcher.game_bin_dir("ff").join("circuit"), &marker);
    let disc = tmp.path().join("ff.iso");
    verified_disc(&launcher, "ff", &disc);
    assert_eq!(
        launched_args(&launcher, "ff", &marker),
        ["--no-launcher", "--game", &*disc.to_string_lossy(), "--data", &*launcher.game_data_dir("ff").to_string_lossy()]
    );

    // Only the settings a port knows are written, and only values it can do
    for (key, value) in [("resolution", "display"), ("aspect", "16:9"), ("audio_mode", "hrtf")] {
        launcher.set_unified_setting(&json!({ "key": key, "value": value })).unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    let circuit = loop {
        // a port that's still closing keeps its settings
        launcher.sync_all_games().unwrap();
        let vals = ini::read_settings(&launcher.game_settings_path("ff"));
        if vals.contains_key("resolution") || Instant::now() > deadline {
            break vals;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(circuit.get("resolution").map(String::as_str), Some("4x"));
    assert!(!circuit.contains_key("aspect"));
    let open_sky = ini::read_settings(&launcher.game_settings_path("lr"));
    assert_eq!(open_sky.get("resolution").map(String::as_str), Some("display"));
    assert_eq!(open_sky.get("aspect").map(String::as_str), Some("16:9"));
    assert!(!open_sky.contains_key("audio_mode"));
    for (game, key, value, ok) in [
        ("ff", "resolution", "display", false),
        ("ff", "aspect", "16:9", false),
        ("ff", "fullscreen", "on", true),
        ("nb", "mouse_look", "off", false),
        ("nb", "bind.keyboard.game.up", "W", true),
        ("nb", "bind.keyboard.game.purge_weapon", "P", false),
    ] {
        let set = launcher.set_game_setting(&json!({ "game": game, "key": key, "value": value }));
        assert_eq!(set.is_ok(), ok, "{game} {key}={value}");
    }
}

#[test]
fn test_scan_matches_each_nexus_disc_to_its_own_title() {
    let tmp = TempDir::new("nexus");
    let mut launcher = NestLauncher::new(Some(tmp.path().join("data"))).unwrap();
    // the discs made here can't have the real executable
    for title in &mut std::sync::Arc::get_mut(&mut launcher).unwrap().titles {
        title.as_object_mut().unwrap().remove("executable_sha256");
    }
    let discs = tmp.path().join("discs");
    fs::create_dir_all(&discs).unwrap();
    for (name, boot) in [("a.iso", "SLUS_209.86"), ("b.iso", "SLUS_210.79")] {
        let cnf = format!("BOOT2 = cdrom0:\\{boot};1\r\n");
        fs::write(discs.join(name), build_synthetic_iso(&[("SYSTEM.CNF;1", cnf.as_bytes()), (&format!("{boot};1"), b"ELF")])).unwrap();
    }
    let scan = launcher.scan_disc_folder(&json!({ "path": discs.to_string_lossy() })).unwrap();
    for (game, name) in [("nx", "a.iso"), ("nxr", "b.iso")] {
        let found = scan["matched"].as_array().unwrap().iter().find(|m| m["game"] == game).unwrap();
        assert_eq!(found["path"], json!(discs.join(name).to_string_lossy()), "{scan}");
    }
}

#[test]
fn test_ports_in_development_unlock_once_available() {
    use crate::gui::screens::common::{primary_action_for, Primary};
    let mut t = json!({ "status": "dev", "installed": false, "disc": { "status": "missing" }, "download": { "busy": false, "asset_name": null } });
    assert_eq!(primary_action_for(&t).0, Primary::Disabled);
    t["download"]["asset_name"] = json!("Open-Sky-0.1-linux-x64.AppImage");
    assert_eq!(primary_action_for(&t).0, Primary::Install);
    t["installed"] = json!(true);
    assert_eq!(primary_action_for(&t).0, Primary::Disc);
    t["disc"]["status"] = json!("verified");
    assert_eq!(primary_action_for(&t).0, Primary::Play);
    t["status"] = json!("planned");
    assert_eq!(primary_action_for(&t).0, Primary::Disabled);
}

#[test]
fn test_catalog_scope_abbreviations() {
    let catalog: serde_json::Value = serde_json::from_str(crate::assets::CATALOG_JSON).unwrap();
    let titles = catalog["titles"].as_array().unwrap();
    assert!(!titles.is_empty());

    let mut by_id = std::collections::HashMap::new();
    for t in titles {
        let id = t["id"].as_str().unwrap();
        let label = crate::gui::screens::common::scope_pill_label(t);
        assert!(!label.is_empty(), "missing abbr for {id}");
        assert!(label.len() <= 8, "scope label too long for {id}: {label}");
        assert!(!label.contains(char::is_whitespace), "scope label should be compact for {id}: {label}");
        by_id.insert(id, label);
    }

    for (id, expected) in [
        ("ac2", "AC2"),
        ("aa", "AC2:AA"),
        ("ac3", "AC3"),
        ("sl", "SL"),
        ("ac4", "AC4"),
        ("fa", "FA"),
        ("ac5", "ACV"),
        ("vd", "VD"),
    ] {
        assert_eq!(by_id.get(id).map(String::as_str), Some(expected), "id={id}");
    }

    // Fallback when abbr is absent uses uppercased id.
    assert_eq!(crate::gui::screens::common::scope_pill_label(&json!({ "id": "ac6" })), "AC6");
}

