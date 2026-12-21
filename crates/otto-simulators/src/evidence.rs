//! Repeatable simulator evidence capture & fixture replay helpers for
//! Design Hall design reviews (OT-34.26).
//!
//! Captures structured screenshot, device profile, viewport metrics, masked
//! URL/deep-link, FIPS 180-4 SHA-256 image digest, timestamp, and
//! reproducibility metadata from a booted iOS Simulator or Android Emulator,
//! and replays repeatable UI fixtures (e.g. a sign-in flow) while:
//!   - masking sensitive credentials/tokens in URLs and step inputs;
//!   - labeling unsupported simulator interactions (such as `hover`,
//!     `right_click`, `file_upload`, `keyboard_shortcut`, or missing `idb`)
//!     explicitly rather than silently skipping or crashing;
//!   - recording the first divergent/unsupported step with viewport, version,
//!     and masked evidence metadata ready to attach to `otto-design`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::types::{
    Appearance, DeviceCapabilities, FormFactor, Orientation, Platform, ScreenshotFormat, SimDevice,
};

const SENSITIVE_KEY_FRAGMENTS: &[&str] = &[
    "password",
    "passwd",
    "passcode",
    "secret",
    "token",
    "otp",
    "pin",
    "auth",
    "session",
    "cookie",
    "api_key",
    "apikey",
    "credential",
    "bearer",
];

// ---------------------------------------------------------------------------
// Pure-Rust FIPS 180-4 SHA-256 (zero external crate deps)
// ---------------------------------------------------------------------------

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// Compute lowercase 64-character hex SHA-256 digest of `data`.
pub fn sha256_hex(data: &[u8]) -> String {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9).div_ceil(64) * 64);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (slot, bytes) in w.iter_mut().zip(chunk.as_chunks::<4>().0) {
            *slot = u32::from_be_bytes(*bytes);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for (&k, &wi) in SHA256_K.iter().zip(w.iter()) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(k)
                .wrapping_add(wi);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{word:08x}");
    }
    out
}

// ---------------------------------------------------------------------------
// Masking helpers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimRedaction {
    pub field: String,
    pub mask_kind: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimMaskRegion {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub label: String,
    pub reason: String,
}

// ---------------------------------------------------------------------------
// Pure-Rust PNG pixel-region redaction (zero extra crate dependencies)
// ---------------------------------------------------------------------------

const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// Compile-time 256-entry IEEE 802.3 CRC-32 lookup table (poly 0xEDB88320).
const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc = (crc >> 8) ^ CRC32_TABLE[((crc ^ u32::from(b)) & 0xFF) as usize];
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    const MOD_ADLER: u32 = 65521;
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in data {
        a = (a + u32::from(byte)) % MOD_ADLER;
        b = (b + a) % MOD_ADLER;
    }
    (b << 16) | a
}

#[derive(Debug, Clone)]
pub struct DecodedPng {
    pub width: u32,
    pub height: u32,
    /// Normalized 4 bytes per pixel (RGBA, 8-bit per channel).
    pub rgba: Vec<u8>,
}

struct BitReader<'a> {
    data: &'a [u8],
    byte_pos: usize,
    bit_buf: u32,
    bit_count: u8,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            byte_pos: 0,
            bit_buf: 0,
            bit_count: 0,
        }
    }

    fn ensure(&mut self, n: u8) -> otto_core::Result<()> {
        while self.bit_count < n {
            if self.byte_pos >= self.data.len() {
                return Err(otto_core::Error::Invalid("truncated deflate stream".into()));
            }
            self.bit_buf |= u32::from(self.data[self.byte_pos]) << self.bit_count;
            self.byte_pos += 1;
            self.bit_count += 8;
        }
        Ok(())
    }

    fn read_bits(&mut self, n: u8) -> otto_core::Result<u32> {
        if n == 0 {
            return Ok(0);
        }
        self.ensure(n)?;
        let val = self.bit_buf & ((1u32 << n) - 1);
        self.bit_buf >>= n;
        self.bit_count -= n;
        Ok(val)
    }

    fn align_byte(&mut self) {
        let drop_bits = self.bit_count % 8;
        self.bit_buf >>= drop_bits;
        self.bit_count -= drop_bits;
    }

    fn read_u16_le_aligned(&mut self) -> otto_core::Result<u16> {
        self.align_byte();
        let lo = self.read_bits(8)? as u16;
        let hi = self.read_bits(8)? as u16;
        Ok(lo | (hi << 8))
    }

    fn read_exact_aligned(&mut self, len: usize, out: &mut Vec<u8>) -> otto_core::Result<()> {
        self.align_byte();
        let mut remaining = len;
        while self.bit_count >= 8 && remaining > 0 {
            out.push((self.bit_buf & 0xFF) as u8);
            self.bit_buf >>= 8;
            self.bit_count -= 8;
            remaining -= 1;
        }
        if self.byte_pos + remaining > self.data.len() {
            return Err(otto_core::Error::Invalid(
                "truncated deflate stored block".into(),
            ));
        }
        out.extend_from_slice(&self.data[self.byte_pos..self.byte_pos + remaining]);
        self.byte_pos += remaining;
        Ok(())
    }
}

struct HuffmanTree {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl HuffmanTree {
    fn from_lengths(lengths: &[u8]) -> otto_core::Result<Self> {
        let mut counts = [0u16; 16];
        for &len in lengths {
            if len as usize > 15 {
                return Err(otto_core::Error::Invalid(
                    "invalid huffman code length".into(),
                ));
            }
            if len > 0 {
                counts[len as usize] += 1;
            }
        }
        let mut offsets = [0usize; 16];
        let mut total = 0usize;
        for bits in 1..=15 {
            offsets[bits] = total;
            total += counts[bits] as usize;
        }
        let mut symbols = vec![0u16; total];
        for (sym, &len) in lengths.iter().enumerate() {
            if len > 0 {
                let idx = offsets[len as usize];
                symbols[idx] = sym as u16;
                offsets[len as usize] += 1;
            }
        }
        Ok(Self { counts, symbols })
    }

    fn decode(&self, br: &mut BitReader<'_>) -> otto_core::Result<u16> {
        let mut code: i32 = 0;
        let mut first: i32 = 0;
        let mut index: usize = 0;
        for len in 1..=15 {
            code |= br.read_bits(1)? as i32;
            let count = i32::from(self.counts[len]);
            if code - count < first {
                return Ok(self.symbols[index + (code - first) as usize]);
            }
            index += count as usize;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err(otto_core::Error::Invalid(
            "invalid huffman code in deflate stream".into(),
        ))
    }
}

fn inflate_zlib(zlib: &[u8], max_out: usize) -> otto_core::Result<Vec<u8>> {
    if zlib.len() < 6 {
        return Err(otto_core::Error::Invalid("truncated zlib stream".into()));
    }
    let cmf = zlib[0];
    let flg = zlib[1];
    if (cmf & 0x0F) != 8 || ((u16::from(cmf) * 256 + u16::from(flg)) % 31) != 0 {
        return Err(otto_core::Error::Invalid("invalid zlib header".into()));
    }
    let mut start = 2usize;
    if (flg & 0x20) != 0 {
        start += 4;
        if zlib.len() < start + 4 {
            return Err(otto_core::Error::Invalid(
                "truncated zlib preset dict".into(),
            ));
        }
    }
    let mut br = BitReader::new(&zlib[start..]);
    let mut out = Vec::new();

    const LEN_BASE: [usize; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    ];
    const LEN_EXTRA: [u8; 29] = [
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
    ];
    const DIST_BASE: [usize; 30] = [
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
        2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
    ];
    const DIST_EXTRA: [u8; 30] = [
        0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12,
        13, 13,
    ];
    const CL_ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];

    loop {
        let bfinal = br.read_bits(1)?;
        let btype = br.read_bits(2)?;
        match btype {
            0 => {
                let len = br.read_u16_le_aligned()?;
                let nlen = br.read_u16_le_aligned()?;
                if len != !nlen {
                    return Err(otto_core::Error::Invalid(
                        "corrupt stored deflate block".into(),
                    ));
                }
                if out.len().saturating_add(usize::from(len)) > max_out {
                    return Err(otto_core::Error::PayloadTooLarge(
                        "inflated PNG exceeds limit".into(),
                    ));
                }
                br.read_exact_aligned(usize::from(len), &mut out)?;
            }
            1 | 2 => {
                let (lit_tree, dist_tree) = if btype == 1 {
                    let mut lit_lens = vec![0u8; 288];
                    for b in &mut lit_lens[0..=143] {
                        *b = 8;
                    }
                    for b in &mut lit_lens[144..=255] {
                        *b = 9;
                    }
                    for b in &mut lit_lens[256..=279] {
                        *b = 7;
                    }
                    for b in &mut lit_lens[280..=287] {
                        *b = 8;
                    }
                    let dist_lens = vec![5u8; 32];
                    (
                        HuffmanTree::from_lengths(&lit_lens)?,
                        HuffmanTree::from_lengths(&dist_lens)?,
                    )
                } else {
                    let hlit = br.read_bits(5)? as usize + 257;
                    let hdist = br.read_bits(5)? as usize + 1;
                    let hclen = br.read_bits(4)? as usize + 4;
                    let mut cl_lens = [0u8; 19];
                    for i in 0..hclen {
                        cl_lens[CL_ORDER[i]] = br.read_bits(3)? as u8;
                    }
                    let cl_tree = HuffmanTree::from_lengths(&cl_lens)?;
                    let total_codes = hlit + hdist;
                    let mut lengths = Vec::with_capacity(total_codes);
                    while lengths.len() < total_codes {
                        let sym = cl_tree.decode(&mut br)?;
                        match sym {
                            0..=15 => lengths.push(sym as u8),
                            16 => {
                                let prev = *lengths.last().ok_or_else(|| {
                                    otto_core::Error::Invalid("invalid repeat code".into())
                                })?;
                                let rep = br.read_bits(2)? as usize + 3;
                                lengths.resize(lengths.len() + rep, prev);
                            }
                            17 => {
                                let rep = br.read_bits(3)? as usize + 3;
                                lengths.resize(lengths.len() + rep, 0);
                            }
                            18 => {
                                let rep = br.read_bits(7)? as usize + 11;
                                lengths.resize(lengths.len() + rep, 0);
                            }
                            _ => {
                                return Err(otto_core::Error::Invalid(
                                    "invalid code length symbol".into(),
                                ))
                            }
                        }
                    }
                    if lengths.len() != total_codes {
                        return Err(otto_core::Error::Invalid(
                            "huffman table length overflow".into(),
                        ));
                    }
                    (
                        HuffmanTree::from_lengths(&lengths[..hlit])?,
                        HuffmanTree::from_lengths(&lengths[hlit..])?,
                    )
                };

                loop {
                    let sym = lit_tree.decode(&mut br)?;
                    match sym {
                        0..=255 => {
                            if out.len() >= max_out {
                                return Err(otto_core::Error::PayloadTooLarge(
                                    "inflated PNG exceeds limit".into(),
                                ));
                            }
                            out.push(sym as u8);
                        }
                        256 => break,
                        257..=285 => {
                            let idx = (sym - 257) as usize;
                            let length = LEN_BASE[idx] + br.read_bits(LEN_EXTRA[idx])? as usize;
                            let dist_sym = dist_tree.decode(&mut br)? as usize;
                            if dist_sym >= DIST_BASE.len() {
                                return Err(otto_core::Error::Invalid(
                                    "invalid deflate distance".into(),
                                ));
                            }
                            let dist =
                                DIST_BASE[dist_sym] + br.read_bits(DIST_EXTRA[dist_sym])? as usize;
                            if dist == 0 || dist > out.len() {
                                return Err(otto_core::Error::Invalid(
                                    "deflate distance out of range".into(),
                                ));
                            }
                            if out.len().saturating_add(length) > max_out {
                                return Err(otto_core::Error::PayloadTooLarge(
                                    "inflated PNG exceeds limit".into(),
                                ));
                            }
                            for _ in 0..length {
                                let b = out[out.len() - dist];
                                out.push(b);
                            }
                        }
                        _ => {
                            return Err(otto_core::Error::Invalid(
                                "invalid deflate literal symbol".into(),
                            ))
                        }
                    }
                }
            }
            _ => {
                return Err(otto_core::Error::Invalid(
                    "invalid deflate block type".into(),
                ))
            }
        }
        if bfinal != 0 {
            break;
        }
    }
    Ok(out)
}

fn paeth_predictor(a: u8, b: u8, c: u8) -> u8 {
    let a = i32::from(a);
    let b = i32::from(b);
    let c = i32::from(c);
    let p = a + b - c;
    let pa = (p - a).abs();
    let pb = (p - b).abs();
    let pc = (p - c).abs();
    if pa <= pb && pa <= pc {
        a as u8
    } else if pb <= pc {
        b as u8
    } else {
        c as u8
    }
}

/// Decode a standard 8-bit non-interlaced PNG (Gray, RGB, GrayA, or RGBA) to RGBA pixels.
pub fn decode_png_rgba(bytes: &[u8]) -> otto_core::Result<DecodedPng> {
    if bytes.len() < 33 || bytes[..8] != PNG_SIG {
        return Err(otto_core::Error::Invalid(
            "cannot mask non-PNG screenshot: invalid PNG signature".into(),
        ));
    }
    let mut pos = 8usize;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut color_type = 0u8;
    let mut seen_ihdr = false;
    let mut idat = Vec::new();

    while pos + 12 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
            as usize;
        let ctype = &bytes[pos + 4..pos + 8];
        let data_start = pos + 8;
        let data_end = data_start
            .checked_add(len)
            .ok_or_else(|| otto_core::Error::Invalid("PNG chunk length overflow".into()))?;
        if data_end + 4 > bytes.len() {
            return Err(otto_core::Error::Invalid("truncated PNG chunk".into()));
        }
        let chunk_data = &bytes[data_start..data_end];
        if ctype == b"IHDR" {
            if len != 13 {
                return Err(otto_core::Error::Invalid("invalid PNG IHDR length".into()));
            }
            width =
                u32::from_be_bytes([chunk_data[0], chunk_data[1], chunk_data[2], chunk_data[3]]);
            height =
                u32::from_be_bytes([chunk_data[4], chunk_data[5], chunk_data[6], chunk_data[7]]);
            let bit_depth = chunk_data[8];
            color_type = chunk_data[9];
            let compression = chunk_data[10];
            let filter = chunk_data[11];
            let interlace = chunk_data[12];
            if width == 0 || height == 0 || width > 8192 || height > 8192 {
                return Err(otto_core::Error::Invalid(
                    "unsupported PNG dimensions for masking".into(),
                ));
            }
            if bit_depth != 8 || compression != 0 || filter != 0 || interlace != 0 {
                return Err(otto_core::Error::Invalid(
                    "only 8-bit non-interlaced PNGs are supported for pixel masking".into(),
                ));
            }
            seen_ihdr = true;
        } else if ctype == b"IDAT" {
            idat.extend_from_slice(chunk_data);
        } else if ctype == b"IEND" {
            break;
        }
        pos = data_end + 4;
    }

    if !seen_ihdr || idat.is_empty() {
        return Err(otto_core::Error::Invalid(
            "cannot mask non-PNG screenshot: PNG missing IHDR or IDAT".into(),
        ));
    }
    let bpp: usize = match color_type {
        0 => 1,
        2 => 3,
        4 => 2,
        6 => 4,
        _ => {
            return Err(otto_core::Error::Invalid(format!(
                "PNG color type {color_type} unsupported for pixel masking"
            )));
        }
    };
    let stride = (width as usize)
        .checked_mul(bpp)
        .ok_or_else(|| otto_core::Error::Invalid("PNG stride overflow".into()))?;
    let expected_raw = (stride + 1)
        .checked_mul(height as usize)
        .ok_or_else(|| otto_core::Error::Invalid("PNG size overflow".into()))?;
    if expected_raw > 64 * 1024 * 1024 {
        return Err(otto_core::Error::PayloadTooLarge(
            "decoded PNG exceeds 64 MiB masking limit".into(),
        ));
    }

    let raw = inflate_zlib(&idat, expected_raw)?;
    if raw.len() != expected_raw {
        return Err(otto_core::Error::Invalid(format!(
            "PNG scanline length mismatch: expected {expected_raw}, got {}",
            raw.len()
        )));
    }

    let mut unfilt = vec![0u8; stride * (height as usize)];
    for y in 0..height as usize {
        let row_in = &raw[y * (stride + 1)..(y + 1) * (stride + 1)];
        let filter = row_in[0];
        let src = &row_in[1..];
        let row_off = y * stride;
        for x in 0..stride {
            let left = if x >= bpp {
                unfilt[row_off + x - bpp]
            } else {
                0
            };
            let up = if y > 0 {
                unfilt[row_off - stride + x]
            } else {
                0
            };
            let up_left = if y > 0 && x >= bpp {
                unfilt[row_off - stride + x - bpp]
            } else {
                0
            };
            let v = match filter {
                0 => src[x],
                1 => src[x].wrapping_add(left),
                2 => src[x].wrapping_add(up),
                3 => src[x].wrapping_add(((u16::from(left) + u16::from(up)) / 2) as u8),
                4 => src[x].wrapping_add(paeth_predictor(left, up, up_left)),
                _ => {
                    return Err(otto_core::Error::Invalid(format!(
                        "unknown PNG filter {filter}"
                    )))
                }
            };
            unfilt[row_off + x] = v;
        }
    }

    let mut rgba = Vec::with_capacity((width as usize) * (height as usize) * 4);
    for px in unfilt.chunks_exact(bpp) {
        match bpp {
            1 => rgba.extend_from_slice(&[px[0], px[0], px[0], 255]),
            2 => rgba.extend_from_slice(&[px[0], px[0], px[0], px[1]]),
            3 => rgba.extend_from_slice(&[px[0], px[1], px[2], 255]),
            4 => rgba.extend_from_slice(px),
            _ => unreachable!(),
        }
    }

    Ok(DecodedPng {
        width,
        height,
        rgba,
    })
}

fn push_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let crc_start = out.len();
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let crc = crc32(&out[crc_start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// Encode RGBA 8-bit pixels as a valid standard PNG (using uncompressed zlib blocks).
pub fn encode_png_rgba(width: u32, height: u32, rgba: &[u8]) -> otto_core::Result<Vec<u8>> {
    let expected = (width as usize) * (height as usize) * 4;
    if rgba.len() != expected {
        return Err(otto_core::Error::Invalid(
            "RGBA buffer length mismatch".into(),
        ));
    }
    let stride = (width as usize) * 4;
    let mut raw = Vec::with_capacity((stride + 1) * (height as usize));
    for y in 0..height as usize {
        raw.push(0); // Filter type 0 (None)
        raw.extend_from_slice(&rgba[y * stride..(y + 1) * stride]);
    }

    let mut zlib = Vec::with_capacity(raw.len() + (raw.len() / 65535 + 1) * 5 + 6);
    zlib.push(0x78);
    zlib.push(0x01);
    let mut offset = 0usize;
    while offset < raw.len() {
        let chunk_len = (raw.len() - offset).min(65535);
        let is_final = offset + chunk_len >= raw.len();
        zlib.push(if is_final { 1 } else { 0 });
        let len_u16 = chunk_len as u16;
        zlib.extend_from_slice(&len_u16.to_le_bytes());
        zlib.extend_from_slice(&(!len_u16).to_le_bytes());
        zlib.extend_from_slice(&raw[offset..offset + chunk_len]);
        offset += chunk_len;
    }
    if raw.is_empty() {
        zlib.extend_from_slice(&[1, 0, 0, 0xFF, 0xFF]);
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut out = Vec::with_capacity(zlib.len() + 64);
    out.extend_from_slice(&PNG_SIG);
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 6; // RGBA
    push_png_chunk(&mut out, b"IHDR", &ihdr);
    push_png_chunk(&mut out, b"IDAT", &zlib);
    push_png_chunk(&mut out, b"IEND", &[]);
    Ok(out)
}

/// Apply opaque black pixel redaction over every requested [`SimMaskRegion`] in a PNG.
/// Fails closed if the image is not a valid supported PNG.
pub fn mask_png_regions(bytes: &[u8], regions: &[SimMaskRegion]) -> otto_core::Result<Vec<u8>> {
    if regions.is_empty() {
        return Ok(bytes.to_vec());
    }
    let mut decoded = decode_png_rgba(bytes)?;
    let w = decoded.width;
    let h = decoded.height;
    for r in regions {
        let x0 = r.x.min(w);
        let y0 = r.y.min(h);
        let x1 = r.x.saturating_add(r.width).min(w);
        let y1 = r.y.saturating_add(r.height).min(h);
        for y in y0..y1 {
            for x in x0..x1 {
                let idx = ((y as usize) * (w as usize) + (x as usize)) * 4;
                decoded.rgba[idx] = 0;
                decoded.rgba[idx + 1] = 0;
                decoded.rgba[idx + 2] = 0;
                decoded.rgba[idx + 3] = 255;
            }
        }
    }
    encode_png_rgba(w, h, &decoded.rgba)
}

/// Returns `true` when `state` is merely a low-level input dispatch
/// acknowledgement (e.g. `"tapped"`, `"typed"`, `"url_opened"`) rather than an
/// observed application outcome.
pub fn is_dispatch_only_state(state: &str) -> bool {
    matches!(
        state.trim().to_ascii_lowercase().as_str(),
        "tapped"
            | "clicked"
            | "typed"
            | "swiped"
            | "text_entered"
            | "key_sent"
            | "url_opened"
            | "dispatched"
            | "input_dispatched"
            | "key_pressed"
            | "acknowledged"
            | "ack"
    )
}

pub fn is_sensitive_key(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    SENSITIVE_KEY_FRAGMENTS.iter().any(|f| lower.contains(f))
}

/// Mask embedded credentials and sensitive query parameters in a URL/deep-link.
pub fn mask_url(raw: &str) -> (String, Vec<SimRedaction>) {
    let mut redactions = Vec::new();
    let mut out = raw.to_string();

    if let Some(scheme_end) = out.find("://") {
        let rest = &out[scheme_end + 3..];
        let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        if let Some(at_pos) = rest[..auth_end].find('@') {
            let prefix = &out[..scheme_end + 3];
            let suffix = &rest[at_pos + 1..];
            out = format!("{prefix}[MASKED]@{suffix}");
            redactions.push(SimRedaction {
                field: "url.userinfo".into(),
                mask_kind: "credential".into(),
                reason: "stripped embedded URL credentials".into(),
            });
        }
    }

    if let Some(q_pos) = out.find('?') {
        let (base, rest) = out.split_at(q_pos + 1);
        let (query, frag) = match rest.find('#') {
            Some(f) => (&rest[..f], &rest[f..]),
            None => (rest, ""),
        };
        let mut rebuilt = Vec::new();
        for pair in query.split('&') {
            if let Some((k, _v)) = pair.split_once('=') {
                if is_sensitive_key(k) {
                    rebuilt.push(format!("{k}=[MASKED]"));
                    redactions.push(SimRedaction {
                        field: format!("url.query.{k}"),
                        mask_kind: "query_param".into(),
                        reason: "masked sensitive query parameter".into(),
                    });
                } else {
                    rebuilt.push(pair.to_string());
                }
            } else {
                rebuilt.push(pair.to_string());
            }
        }
        out = format!("{base}{}{frag}", rebuilt.join("&"));
    }

    (out, redactions)
}

// ---------------------------------------------------------------------------
// Evidence capture DTOs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SimEvidenceCaptureReq {
    #[serde(default)]
    pub fixture_id: Option<String>,
    #[serde(default)]
    pub fixture_version: Option<String>,
    /// Optional URL or deep-link to open before capturing the screenshot.
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub auto_forward_localhost: Option<bool>,
    #[serde(default)]
    pub format: ScreenshotFormat,
    /// Include base64 screenshot payload in the response so callers can forward
    /// it directly to `POST /design/artifacts/{id}/evidence`.
    #[serde(default)]
    pub include_image_b64: bool,
    #[serde(default)]
    pub app_version: Option<String>,
    #[serde(default)]
    pub locale: Option<String>,
    #[serde(default)]
    pub deterministic_seed: Option<i64>,
    #[serde(default)]
    pub masked_regions: Vec<SimMaskRegion>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimEvidenceDeviceProfile {
    pub device_id: String,
    pub platform: Platform,
    pub name: String,
    pub os_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_level: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_type: Option<String>,
    pub form_factor: FormFactor,
    pub orientation: Orientation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub appearance: Option<Appearance>,
    pub is_physical: bool,
}

impl SimEvidenceDeviceProfile {
    pub fn from_device(dev: &SimDevice) -> Self {
        Self {
            device_id: dev.id.clone(),
            platform: dev.platform,
            name: dev.name.clone(),
            os_version: dev.os_version.clone(),
            api_level: dev.api_level,
            device_type: dev.device_type.clone(),
            form_factor: dev.form_factor,
            orientation: dev.orientation,
            appearance: dev.appearance,
            is_physical: dev.is_physical,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimEvidenceViewport {
    pub width: u32,
    pub height: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dpi: Option<u32>,
    pub orientation: Orientation,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimReproducibilityMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deterministic_seed: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    pub orientation: Orientation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub appearance: Option<Appearance>,
    pub platform: Platform,
    pub capabilities_snapshot: DeviceCapabilities,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimEvidenceCapture {
    pub evidence_id: String,
    pub surface: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixture_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixture_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_version: Option<String>,
    pub device_profile: SimEvidenceDeviceProfile,
    pub viewport: SimEvidenceViewport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_url: Option<String>,
    #[serde(default)]
    pub forwarded_ports: Vec<u16>,
    pub image_mime: String,
    pub image_sha256: String,
    pub image_bytes_len: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_b64: Option<String>,
    pub captured_at: String,
    pub masked: bool,
    #[serde(default)]
    pub redactions: Vec<SimRedaction>,
    #[serde(default)]
    pub masked_regions: Vec<SimMaskRegion>,
    pub reproducibility: SimReproducibilityMeta,
}

// ---------------------------------------------------------------------------
// Repeatable fixture replay DTOs & unsupported interaction labeling
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum SimReplayStepKind {
    OpenUrl {
        url: String,
        #[serde(default)]
        auto_forward_localhost: Option<bool>,
    },
    Tap {
        x: f64,
        y: f64,
        #[serde(default)]
        normalized: bool,
    },
    Swipe {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        #[serde(default)]
        duration_ms: Option<u32>,
        #[serde(default)]
        normalized: bool,
    },
    InputText {
        field: String,
        text: String,
        #[serde(default)]
        sensitive: bool,
    },
    KeyEvent {
        key: String,
    },
    CaptureScreen {
        #[serde(default)]
        expected_sha256: Option<String>,
    },
    /// Desktop/browser-only pointer hover — explicitly labeled unsupported on simulators.
    Hover {
        #[serde(default)]
        selector: Option<String>,
    },
    /// Desktop/browser-only context click — explicitly labeled unsupported on simulators.
    RightClick {
        #[serde(default)]
        selector: Option<String>,
    },
    /// Desktop browser file picker upload — explicitly labeled unsupported on simulators.
    FileUpload {
        #[serde(default)]
        selector: Option<String>,
    },
    /// Desktop browser chord shortcut — explicitly labeled unsupported on simulators.
    KeyboardShortcut {
        keys: String,
    },
}

impl SimReplayStepKind {
    pub fn action_name(&self) -> &'static str {
        match self {
            SimReplayStepKind::OpenUrl { .. } => "open_url",
            SimReplayStepKind::Tap { .. } => "tap",
            SimReplayStepKind::Swipe { .. } => "swipe",
            SimReplayStepKind::InputText { .. } => "input_text",
            SimReplayStepKind::KeyEvent { .. } => "key_event",
            SimReplayStepKind::CaptureScreen { .. } => "capture_screen",
            SimReplayStepKind::Hover { .. } => "hover",
            SimReplayStepKind::RightClick { .. } => "right_click",
            SimReplayStepKind::FileUpload { .. } => "file_upload",
            SimReplayStepKind::KeyboardShortcut { .. } => "keyboard_shortcut",
        }
    }

    /// Returns `true` for low-level input dispatch steps whose acknowledgement
    /// alone cannot observe an application-level `expected_state`.
    pub fn is_input_dispatch(&self) -> bool {
        matches!(
            self,
            SimReplayStepKind::OpenUrl { .. }
                | SimReplayStepKind::Tap { .. }
                | SimReplayStepKind::Swipe { .. }
                | SimReplayStepKind::InputText { .. }
                | SimReplayStepKind::KeyEvent { .. }
        )
    }

    /// Check whether this interaction is supported on `dev`. Returns
    /// `Some((label, reason))` when unsupported so callers label it explicitly.
    pub fn check_unsupported(&self, dev: &SimDevice) -> Option<(String, String)> {
        match self {
            SimReplayStepKind::Hover { .. } => Some((
                "unsupported_interaction:hover".into(),
                "Mobile simulators do not support desktop pointer hover interactions".into(),
            )),
            SimReplayStepKind::RightClick { .. } => Some((
                "unsupported_interaction:right_click".into(),
                "Mobile simulators do not support secondary mouse button context clicks".into(),
            )),
            SimReplayStepKind::FileUpload { .. } => Some((
                "unsupported_interaction:file_upload".into(),
                "Browser DOM file input upload is not supported directly on mobile simulators"
                    .into(),
            )),
            SimReplayStepKind::KeyboardShortcut { keys } => Some((
                "unsupported_interaction:keyboard_shortcut".into(),
                format!("Desktop keyboard chord '{keys}' is not supported on mobile simulators"),
            )),
            SimReplayStepKind::Tap { .. } if !dev.capabilities.tap => Some((
                "unsupported_interaction:tap".into(),
                format!(
                    "Device '{}' ({}) lacks tap automation capability (install idb for iOS)",
                    dev.name,
                    dev.platform.as_str()
                ),
            )),
            SimReplayStepKind::Swipe { .. } if !dev.capabilities.swipe => Some((
                "unsupported_interaction:swipe".into(),
                format!(
                    "Device '{}' ({}) lacks swipe automation capability",
                    dev.name,
                    dev.platform.as_str()
                ),
            )),
            SimReplayStepKind::InputText { .. } if !dev.capabilities.text => Some((
                "unsupported_interaction:input_text".into(),
                format!(
                    "Device '{}' ({}) lacks text input automation capability",
                    dev.name,
                    dev.platform.as_str()
                ),
            )),
            SimReplayStepKind::KeyEvent { .. } if !dev.capabilities.key_event => Some((
                "unsupported_interaction:key_event".into(),
                format!(
                    "Device '{}' ({}) lacks key_event automation capability",
                    dev.name,
                    dev.platform.as_str()
                ),
            )),
            SimReplayStepKind::OpenUrl { .. } if !dev.capabilities.open_url => Some((
                "unsupported_interaction:open_url".into(),
                format!(
                    "Device '{}' ({}) lacks open_url capability",
                    dev.name,
                    dev.platform.as_str()
                ),
            )),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct SimReplayStepReq {
    pub name: String,
    #[serde(flatten)]
    pub kind: SimReplayStepKind,
    #[serde(default)]
    pub expected_state: Option<String>,
    #[serde(default)]
    pub capture_screenshot: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SimReplayFixtureReq {
    pub fixture_id: String,
    #[serde(default)]
    pub fixture_version: Option<String>,
    #[serde(default)]
    pub app_version: Option<String>,
    #[serde(default)]
    pub locale: Option<String>,
    #[serde(default)]
    pub deterministic_seed: Option<i64>,
    #[serde(default)]
    pub format: ScreenshotFormat,
    #[serde(default)]
    pub masked_regions: Vec<SimMaskRegion>,
    pub steps: Vec<SimReplayStepReq>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SimReplayStepStatus {
    Passed,
    Diverged,
    Failed,
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimReplayStepOutcome {
    pub index: usize,
    pub name: String,
    pub action: String,
    pub status: SimReplayStepStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsupported_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsupported_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screenshot_sha256: Option<String>,
    pub viewport: SimEvidenceViewport,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub inputs: BTreeMap<String, String>,
    pub sensitive: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub redactions: Vec<SimRedaction>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimReplayResult {
    pub evidence_id: String,
    pub surface: String,
    pub fixture_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixture_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_version: Option<String>,
    pub device_profile: SimEvidenceDeviceProfile,
    pub viewport: SimEvidenceViewport,
    pub captured_at: String,
    pub masked: bool,
    pub redactions: Vec<SimRedaction>,
    pub masked_regions: Vec<SimMaskRegion>,
    pub reproducibility: SimReproducibilityMeta,
    pub steps: Vec<SimReplayStepOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_divergent_step_index: Option<usize>,
    pub unsupported_count: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_nist_standard_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn mask_url_masks_credentials_and_sensitive_query_params() {
        let (masked, reds) = mask_url(
            "myapp://signin?email=qa@example.com&token=secret-tok&otp=123456&screen=login",
        );
        assert!(!masked.contains("secret-tok"));
        assert!(!masked.contains("123456"));
        assert!(masked.contains("email=qa@example.com"));
        assert!(masked.contains("screen=login"));
        assert_eq!(reds.len(), 2);

        let (cred_masked, cred_reds) =
            mask_url("https://alice:hunter2@app.example.com/login?api_key=k_live_999&tab=sso");
        assert!(!cred_masked.contains("hunter2"));
        assert!(!cred_masked.contains("k_live_999"));
        assert!(cred_masked.starts_with("https://[MASKED]@app.example.com/login?"));
        assert!(cred_masked.contains("tab=sso"));
        assert_eq!(cred_reds.len(), 2);
    }

    #[test]
    fn unsupported_interactions_are_labeled_explicitly() {
        let dev = SimDevice {
            id: "ios:IOS-1".into(),
            platform: Platform::Ios,
            name: "iPhone 16 Pro".into(),
            udid: Some("IOS-1".into()),
            avd_name: None,
            serial: None,
            state: crate::types::DeviceState::Booted,
            os_version: "18.2".into(),
            api_level: None,
            runtime_id: None,
            device_type: None,
            form_factor: FormFactor::Phone,
            screen: None,
            orientation: Orientation::Portrait,
            appearance: Some(Appearance::Light),
            is_physical: false,
            capabilities: DeviceCapabilities {
                open_url: true,
                screenshot: true,
                tap: false, // e.g., idb not installed
                ..Default::default()
            },
        };

        let (label, _) = SimReplayStepKind::Hover {
            selector: Some("#help".into()),
        }
        .check_unsupported(&dev)
        .unwrap();
        assert_eq!(label, "unsupported_interaction:hover");

        let (tap_label, reason) = SimReplayStepKind::Tap {
            x: 0.5,
            y: 0.5,
            normalized: true,
        }
        .check_unsupported(&dev)
        .unwrap();
        assert_eq!(tap_label, "unsupported_interaction:tap");
        assert!(reason.contains("idb"));
    }

    #[test]
    fn mask_png_regions_blackens_masked_pixels_and_fails_closed_on_non_png() {
        let (w, h) = (16u32, 16u32);
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            rgba.extend_from_slice(&[210, 140, 70, 255]);
        }
        let raw_png = encode_png_rgba(w, h, &rgba).unwrap();
        let masked_png = mask_png_regions(
            &raw_png,
            &[SimMaskRegion {
                x: 4,
                y: 4,
                width: 6,
                height: 6,
                label: "secret-field".into(),
                reason: "PII".into(),
            }],
        )
        .unwrap();

        assert_ne!(sha256_hex(&masked_png), sha256_hex(&raw_png));
        let decoded = decode_png_rgba(&masked_png).unwrap();
        assert_eq!(decoded.width, w);
        assert_eq!(decoded.height, h);
        let pixel = |x: u32, y: u32| -> [u8; 4] {
            let idx = ((y * w + x) * 4) as usize;
            [
                decoded.rgba[idx],
                decoded.rgba[idx + 1],
                decoded.rgba[idx + 2],
                decoded.rgba[idx + 3],
            ]
        };
        assert_eq!(pixel(4, 4), [0, 0, 0, 255]);
        assert_eq!(pixel(9, 9), [0, 0, 0, 255]);
        assert_eq!(pixel(0, 0), [210, 140, 70, 255]);
        assert_eq!(pixel(10, 4), [210, 140, 70, 255]);
        assert_eq!(pixel(15, 15), [210, 140, 70, 255]);

        // Non-PNG bytes MUST fail closed.
        let err = mask_png_regions(
            b"\xFF\xD8\xFF\xE0not-a-png",
            &[SimMaskRegion {
                x: 0,
                y: 0,
                width: 2,
                height: 2,
                label: "x".into(),
                reason: "PII".into(),
            }],
        )
        .unwrap_err();
        assert!(matches!(err, otto_core::Error::Invalid(_)));
    }

    #[test]
    fn is_dispatch_only_state_distinguishes_ack_from_app_outcome() {
        assert!(is_dispatch_only_state("tapped"));
        assert!(is_dispatch_only_state("  URL_OPENED "));
        assert!(is_dispatch_only_state("text_entered"));
        assert!(is_dispatch_only_state("key_sent"));
        assert!(is_dispatch_only_state("swiped"));
        assert!(!is_dispatch_only_state("dashboard_loaded"));
        assert!(!is_dispatch_only_state("signed_in"));
    }
}
