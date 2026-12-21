//! Repeatable browser & simulator evidence attached to a design review
//! (OT-34.26).
//!
//! Attaches structured screenshot, viewport, device profile, URL/deep-link,
//! SHA-256 image digest, reproducibility metadata, and step-by-step replay
//! logs from both **browser** and **simulator** surfaces onto a Design Hall
//! artifact version. Sensitive parameters (passwords, tokens, OTP codes,
//! session secrets) are masked automatically with an auditable redaction trail,
//! unsupported interactions (e.g. `hover`, `right_click`, `file_upload` on a
//! mobile simulator) are explicitly labeled rather than silently skipped, and
//! [`compare_surface_replays`] pinpoints the exact first divergent step across
//! browser and simulator replays of the same fixture.
//!
//! Storage:
//!   - Evidence bundles live under `<data>/design/<artifact_id>/evidence/<id>.json`
//!   - Optional screenshot bytes are stored in the content-addressed [`crate::blobs::BlobStore`]
//!   - A compact index summary is stored in `artifact.meta["review_evidence"]`
//!
//! Routes merged into [`crate::http::router`]:
//!   - `POST /design/artifacts/{id}/evidence`         (ws editor)
//!   - `GET  /design/artifacts/{id}/evidence`         (ws viewer)
//!   - `POST /design/artifacts/{id}/evidence/compare` (ws viewer)

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use base64::Engine;
use chrono::{DateTime, Utc};
use otto_core::auth::AuthUser;
use otto_core::domain::WorkspaceRole;
use otto_core::{new_id, Error, Id, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::http::DesignCtx;
use crate::service::{bound_json, merge_meta, MAX_META_BYTES};

/// Maximum raw screenshot size accepted for review evidence (16 MiB).
pub const MAX_EVIDENCE_IMAGE_BYTES: usize = 16 * 1024 * 1024;
/// Maximum evidence summary entries mirrored into `artifact.meta["review_evidence"]`.
const MAX_META_EVIDENCE_ENTRIES: usize = 24;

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
// Domain types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceSurface {
    Browser,
    Simulator,
}

impl EvidenceSurface {
    pub fn as_str(self) -> &'static str {
        match self {
            EvidenceSurface::Browser => "browser",
            EvidenceSurface::Simulator => "simulator",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvidenceViewport {
    pub width: u32,
    pub height: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orientation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceDeviceProfile {
    pub platform: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub appearance: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceRedaction {
    pub field: String,
    pub mask_kind: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceMaskRegion {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub label: String,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceStepStatus {
    Passed,
    Diverged,
    Failed,
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvidenceStepRecord {
    pub index: usize,
    pub name: String,
    pub action: String,
    pub status: EvidenceStepStatus,
    /// Explicit label for unsupported interactions (e.g. `unsupported_interaction:hover`).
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewport: Option<EvidenceViewport>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub inputs: BTreeMap<String, String>,
    #[serde(default)]
    pub sensitive: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub redactions: Vec<EvidenceRedaction>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewEvidenceRecord {
    pub id: Id,
    pub artifact_id: Id,
    pub version_id: Id,
    pub version_seq: i64,
    pub surface: EvidenceSurface,
    pub fixture_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixture_version: Option<String>,
    pub device_profile: EvidenceDeviceProfile,
    pub viewport: EvidenceViewport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_mime: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_bytes_len: Option<u64>,
    pub captured_at: DateTime<Utc>,
    pub masked: bool,
    #[serde(default)]
    pub redactions: Vec<EvidenceRedaction>,
    #[serde(default)]
    pub masked_regions: Vec<EvidenceMaskRegion>,
    #[serde(default)]
    pub reproducibility: Value,
    #[serde(default)]
    pub steps: Vec<EvidenceStepRecord>,
    pub created_by: Id,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DivergentStep {
    pub step_index: usize,
    pub step_name: String,
    pub action: String,
    pub artifact_version_id: Id,
    pub artifact_version_seq: i64,
    pub browser_status: EvidenceStepStatus,
    pub simulator_status: EvidenceStepStatus,
    pub reason: String,
    pub browser_viewport: EvidenceViewport,
    pub simulator_viewport: EvidenceViewport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_evidence_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub simulator_evidence_sha256: Option<String>,
    pub masked: bool,
    pub redactions: Vec<EvidenceRedaction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnsupportedInteraction {
    pub surface: EvidenceSurface,
    pub step_index: usize,
    pub step_name: String,
    pub action: String,
    pub label: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplayComparisonReport {
    pub artifact_id: Id,
    pub fixture_id: String,
    pub browser_evidence_id: Id,
    pub simulator_evidence_id: Id,
    pub version_id: Id,
    pub version_seq: i64,
    pub browser_viewport: EvidenceViewport,
    pub simulator_viewport: EvidenceViewport,
    pub matched: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_divergent_step: Option<DivergentStep>,
    pub unsupported_interactions: Vec<UnsupportedInteraction>,
    pub masked: bool,
    pub total_redactions: usize,
    pub compared_at: DateTime<Utc>,
}

// ---------------------------------------------------------------------------
// Masking & sanitization helpers
// ---------------------------------------------------------------------------

pub fn is_sensitive_field(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "code"
        || lower.ends_with("_code")
        || SENSITIVE_KEY_FRAGMENTS.iter().any(|f| lower.contains(f))
}

// ---------------------------------------------------------------------------
// Pure-Rust PNG pixel-region redaction (no extra crate dependencies)
// ---------------------------------------------------------------------------

const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

#[derive(Debug, Clone)]
pub struct DecodedPng {
    pub width: u32,
    pub height: u32,
    /// Always normalized to 4 bytes per pixel (RGBA, 8-bit per channel).
    pub rgba: Vec<u8>,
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

    fn ensure(&mut self, n: u8) -> Result<()> {
        while self.bit_count < n {
            if self.byte_pos >= self.data.len() {
                return Err(Error::Invalid("truncated deflate stream".into()));
            }
            self.bit_buf |= u32::from(self.data[self.byte_pos]) << self.bit_count;
            self.byte_pos += 1;
            self.bit_count += 8;
        }
        Ok(())
    }

    fn read_bits(&mut self, n: u8) -> Result<u32> {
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

    fn read_u16_le_aligned(&mut self) -> Result<u16> {
        self.align_byte();
        let lo = self.read_bits(8)? as u16;
        let hi = self.read_bits(8)? as u16;
        Ok(lo | (hi << 8))
    }

    fn read_exact_aligned(&mut self, len: usize, out: &mut Vec<u8>) -> Result<()> {
        self.align_byte();
        let mut remaining = len;
        while self.bit_count >= 8 && remaining > 0 {
            out.push((self.bit_buf & 0xFF) as u8);
            self.bit_buf >>= 8;
            self.bit_count -= 8;
            remaining -= 1;
        }
        if self.byte_pos + remaining > self.data.len() {
            return Err(Error::Invalid("truncated deflate stored block".into()));
        }
        out.extend_from_slice(&self.data[self.byte_pos..self.byte_pos + remaining]);
        self.byte_pos += remaining;
        Ok(())
    }
}

struct HuffmanTree {
    /// For each bit length 1..=15: (first_code, first_symbol_idx, count).
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl HuffmanTree {
    fn from_lengths(lengths: &[u8]) -> Result<Self> {
        let mut counts = [0u16; 16];
        for &len in lengths {
            if len as usize > 15 {
                return Err(Error::Invalid("invalid huffman code length".into()));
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

    fn decode(&self, br: &mut BitReader<'_>) -> Result<u16> {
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
        Err(Error::Invalid(
            "invalid huffman code in deflate stream".into(),
        ))
    }
}

fn inflate_zlib(zlib: &[u8], max_out: usize) -> Result<Vec<u8>> {
    if zlib.len() < 6 {
        return Err(Error::Invalid("truncated zlib stream".into()));
    }
    let cmf = zlib[0];
    let flg = zlib[1];
    if (cmf & 0x0F) != 8 || ((u16::from(cmf) * 256 + u16::from(flg)) % 31) != 0 {
        return Err(Error::Invalid("invalid zlib header".into()));
    }
    let mut start = 2usize;
    if (flg & 0x20) != 0 {
        start += 4;
        if zlib.len() < start + 4 {
            return Err(Error::Invalid("truncated zlib preset dict".into()));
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
                    return Err(Error::Invalid("corrupt stored deflate block".into()));
                }
                if out.len().saturating_add(usize::from(len)) > max_out {
                    return Err(Error::PayloadTooLarge("inflated PNG exceeds limit".into()));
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
                                let prev = *lengths
                                    .last()
                                    .ok_or_else(|| Error::Invalid("invalid repeat code".into()))?;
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
                            _ => return Err(Error::Invalid("invalid code length symbol".into())),
                        }
                    }
                    if lengths.len() != total_codes {
                        return Err(Error::Invalid("huffman table length overflow".into()));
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
                                return Err(Error::PayloadTooLarge(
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
                                return Err(Error::Invalid("invalid deflate distance".into()));
                            }
                            let dist =
                                DIST_BASE[dist_sym] + br.read_bits(DIST_EXTRA[dist_sym])? as usize;
                            if dist == 0 || dist > out.len() {
                                return Err(Error::Invalid("deflate distance out of range".into()));
                            }
                            if out.len().saturating_add(length) > max_out {
                                return Err(Error::PayloadTooLarge(
                                    "inflated PNG exceeds limit".into(),
                                ));
                            }
                            for _ in 0..length {
                                let b = out[out.len() - dist];
                                out.push(b);
                            }
                        }
                        _ => return Err(Error::Invalid("invalid deflate literal symbol".into())),
                    }
                }
            }
            _ => return Err(Error::Invalid("invalid deflate block type".into())),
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
pub fn decode_png_rgba(bytes: &[u8]) -> Result<DecodedPng> {
    if bytes.len() < 33 || bytes[..8] != PNG_SIG {
        return Err(Error::Invalid(
            "image cannot be pixel-masked: invalid PNG signature".into(),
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
            .ok_or_else(|| Error::Invalid("PNG chunk length overflow".into()))?;
        if data_end + 4 > bytes.len() {
            return Err(Error::Invalid("truncated PNG chunk".into()));
        }
        let chunk_data = &bytes[data_start..data_end];
        if ctype == b"IHDR" {
            if len != 13 {
                return Err(Error::Invalid("invalid PNG IHDR length".into()));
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
                return Err(Error::Invalid(
                    "unsupported PNG dimensions for masking".into(),
                ));
            }
            if bit_depth != 8 || compression != 0 || filter != 0 || interlace != 0 {
                return Err(Error::Invalid(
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
        return Err(Error::Invalid("PNG missing IHDR or IDAT".into()));
    }
    let bpp: usize = match color_type {
        0 => 1, // Gray
        2 => 3, // RGB
        4 => 2, // GrayA
        6 => 4, // RGBA
        _ => {
            return Err(Error::Invalid(format!(
                "PNG color type {color_type} unsupported for pixel masking"
            )));
        }
    };
    let stride = (width as usize)
        .checked_mul(bpp)
        .ok_or_else(|| Error::Invalid("PNG stride overflow".into()))?;
    let expected_raw = (stride + 1)
        .checked_mul(height as usize)
        .ok_or_else(|| Error::Invalid("PNG size overflow".into()))?;
    if expected_raw > 64 * 1024 * 1024 {
        return Err(Error::PayloadTooLarge(
            "decoded PNG exceeds 64 MiB masking limit".into(),
        ));
    }

    let raw = inflate_zlib(&idat, expected_raw)?;
    if raw.len() != expected_raw {
        return Err(Error::Invalid(format!(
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
                _ => return Err(Error::Invalid(format!("unknown PNG filter {filter}"))),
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
    let crc = crate::site::zip::crc32(&out[crc_start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// Encode RGBA 8-bit pixels as a valid standard PNG (using uncompressed zlib blocks).
pub fn encode_png_rgba(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>> {
    let expected = (width as usize) * (height as usize) * 4;
    if rgba.len() != expected {
        return Err(Error::Invalid("RGBA buffer length mismatch".into()));
    }
    let stride = (width as usize) * 4;
    let mut raw = Vec::with_capacity((stride + 1) * (height as usize));
    for y in 0..height as usize {
        raw.push(0); // Filter type 0 (None)
        raw.extend_from_slice(&rgba[y * stride..(y + 1) * stride]);
    }

    // Build RFC 1950 zlib stream containing RFC 1951 stored blocks (max 65535 bytes each).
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

/// Apply opaque pixel redaction over every requested [`EvidenceMaskRegion`] in a PNG.
/// Fails closed if the image cannot be decoded or redacted.
pub fn mask_png_regions(bytes: &[u8], regions: &[EvidenceMaskRegion]) -> Result<Vec<u8>> {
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
                // Solid opaque black redaction fill.
                decoded.rgba[idx] = 0;
                decoded.rgba[idx + 1] = 0;
                decoded.rgba[idx + 2] = 0;
                decoded.rgba[idx + 3] = 255;
            }
        }
    }
    encode_png_rgba(w, h, &decoded.rgba)
}

/// Mask sensitive query parameters or userinfo in a URL/deep-link, returning
/// `(masked_url, redactions)`.
pub fn mask_url(raw: &str) -> (String, Vec<EvidenceRedaction>) {
    let mut redactions = Vec::new();
    let mut out = raw.to_string();

    // Strip embedded userinfo `scheme://user:pass@host`
    if let Some(scheme_end) = out.find("://") {
        let rest = &out[scheme_end + 3..];
        let auth_end = rest.find('/').unwrap_or(rest.len());
        if let Some(at_pos) = rest[..auth_end].find('@') {
            let prefix = &out[..scheme_end + 3];
            let suffix = &rest[at_pos + 1..];
            out = format!("{prefix}[MASKED]@{suffix}");
            redactions.push(EvidenceRedaction {
                field: "url.userinfo".into(),
                mask_kind: "credential".into(),
                reason: "stripped embedded URL credentials".into(),
            });
        }
    }

    // Mask sensitive query parameters.
    if let Some(q_pos) = out.find('?') {
        let (base, rest) = out.split_at(q_pos + 1);
        let (query, frag) = match rest.find('#') {
            Some(f) => (&rest[..f], &rest[f..]),
            None => (rest, ""),
        };
        let mut rebuilt = Vec::new();
        for pair in query.split('&') {
            if let Some((k, _v)) = pair.split_once('=') {
                if is_sensitive_field(k) {
                    rebuilt.push(format!("{k}=[MASKED]"));
                    redactions.push(EvidenceRedaction {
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

/// Sanitize a step record in place: mask any sensitive inputs and ensure
/// unsupported interactions carry an explicit human- & machine-readable label.
pub fn sanitize_step(step: &mut EvidenceStepRecord) {
    for (k, v) in step.inputs.iter_mut() {
        if (step.sensitive || is_sensitive_field(k)) && v != "[MASKED]" {
            *v = "[MASKED]".to_string();
            step.redactions.push(EvidenceRedaction {
                field: format!("step[{}].inputs.{k}", step.index),
                mask_kind: "input".into(),
                reason: if step.sensitive {
                    "step marked sensitive".into()
                } else {
                    format!("sensitive field '{k}' masked")
                },
            });
        }
    }
    if step.status == EvidenceStepStatus::Unsupported {
        if step
            .unsupported_label
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
        {
            step.unsupported_label = Some(format!("unsupported_interaction:{}", step.action));
        }
        if step
            .unsupported_reason
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
        {
            step.unsupported_reason = Some(format!(
                "interaction '{}' is not supported on this surface",
                step.action
            ));
        }
    }
}

/// Mask sensitive data across an entire [`ReviewEvidenceRecord`].
pub fn sanitize_evidence(rec: &mut ReviewEvidenceRecord) {
    if let Some(raw_url) = rec.url.clone() {
        let (masked_url, reds) = mask_url(&raw_url);
        rec.url = Some(masked_url);
        rec.redactions.extend(reds);
    }
    for step in &mut rec.steps {
        sanitize_step(step);
        rec.redactions.extend(step.redactions.clone());
    }
    if !rec.redactions.is_empty() || !rec.masked_regions.is_empty() {
        rec.masked = true;
    }
}

// ---------------------------------------------------------------------------
// Cross-surface replay comparator (Browser vs. Simulator)
// ---------------------------------------------------------------------------

/// Returns `true` when `state` is merely a low-level input dispatch
/// acknowledgement (e.g. `"tapped"`, `"typed"`, `"dispatched"`) rather than an
/// observed application outcome.
fn is_dispatch_only_state(state: &str) -> bool {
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

/// Check whether a step that specifies `expected_state` actually captured an
/// observed application outcome (rather than omitting it or recording only a
/// dispatch acknowledgement). Returns `Some(reason)` when the outcome check is
/// unverified/unsupported on that surface.
fn unverified_outcome_reason(
    step: &EvidenceStepRecord,
    surface: EvidenceSurface,
) -> Option<String> {
    let expected = step
        .expected_state
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    if is_dispatch_only_state(expected) {
        return None;
    }
    match step.actual_state.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None => Some(format!(
            "{} recorded no observed application state for expected_state '{expected}' on step '{}'",
            surface.as_str(),
            step.name
        )),
        Some(actual) if is_dispatch_only_state(actual) => Some(format!(
            "{} only acknowledged input dispatch ('{actual}') without observing expected_state '{expected}' on step '{}'",
            surface.as_str(),
            step.name
        )),
        Some(_) => None,
    }
}

/// Validate that two evidence records belong to opposite surfaces (browser vs.
/// simulator) and reference the exact same artifact version, fixture ID, and
/// fixture revision before comparing them.
pub fn validate_comparable_replays(
    browser: &ReviewEvidenceRecord,
    simulator: &ReviewEvidenceRecord,
) -> Result<()> {
    if browser.id == simulator.id {
        return Err(Error::Invalid(
            "cannot compare an evidence record against itself; supply distinct browser and simulator evidence IDs".into(),
        ));
    }
    if browser.surface != EvidenceSurface::Browser {
        return Err(Error::Invalid(format!(
            "browser_evidence_id '{}' has surface '{}', expected 'browser'",
            browser.id,
            browser.surface.as_str()
        )));
    }
    if simulator.surface != EvidenceSurface::Simulator {
        return Err(Error::Invalid(format!(
            "simulator_evidence_id '{}' has surface '{}', expected 'simulator'",
            simulator.id,
            simulator.surface.as_str()
        )));
    }
    if browser.artifact_id != simulator.artifact_id {
        return Err(Error::Invalid(format!(
            "evidence records belong to different artifacts ('{}' vs '{}')",
            browser.artifact_id, simulator.artifact_id
        )));
    }
    if browser.version_id != simulator.version_id || browser.version_seq != simulator.version_seq {
        return Err(Error::Invalid(format!(
            "evidence records target different artifact versions (v{} / {} vs v{} / {})",
            browser.version_seq, browser.version_id, simulator.version_seq, simulator.version_id
        )));
    }
    if browser.fixture_id != simulator.fixture_id {
        return Err(Error::Invalid(format!(
            "evidence records target different fixtures ('{}' vs '{}')",
            browser.fixture_id, simulator.fixture_id
        )));
    }
    if browser.fixture_version != simulator.fixture_version {
        return Err(Error::Invalid(format!(
            "evidence records target different fixture revisions ({:?} vs {:?})",
            browser.fixture_version, simulator.fixture_version
        )));
    }
    Ok(())
}

/// Compare a browser replay and a simulator replay of the same fixture.
///
/// Captures:
/// - the exact **first divergent step** (by step index/name, status mismatch,
///   observed state mismatch against `expected_state` or across surfaces, or
///   unverified dispatch-only state), including artifact version, viewports,
///   evidence SHA-256 digests, and masked redaction trail;
/// - **every unsupported interaction or unverified outcome check** explicitly
///   labeled on either surface.
pub fn compare_surface_replays(
    browser: &ReviewEvidenceRecord,
    simulator: &ReviewEvidenceRecord,
) -> ReplayComparisonReport {
    let mut unsupported_interactions = Vec::new();
    for (surface, rec) in [
        (EvidenceSurface::Browser, browser),
        (EvidenceSurface::Simulator, simulator),
    ] {
        for step in &rec.steps {
            if step.status == EvidenceStepStatus::Unsupported {
                unsupported_interactions.push(UnsupportedInteraction {
                    surface,
                    step_index: step.index,
                    step_name: step.name.clone(),
                    action: step.action.clone(),
                    label: step
                        .unsupported_label
                        .clone()
                        .unwrap_or_else(|| format!("unsupported_interaction:{}", step.action)),
                    reason: step.unsupported_reason.clone().unwrap_or_else(|| {
                        format!("'{}' unsupported on {}", step.action, surface.as_str())
                    }),
                });
            } else if let Some(reason) = unverified_outcome_reason(step, surface) {
                unsupported_interactions.push(UnsupportedInteraction {
                    surface,
                    step_index: step.index,
                    step_name: step.name.clone(),
                    action: step.action.clone(),
                    label: "unsupported_outcome_check".into(),
                    reason,
                });
            }
        }
    }

    let max_len = browser.steps.len().max(simulator.steps.len());
    let mut first_divergent_step: Option<DivergentStep> = None;

    for i in 0..max_len {
        let b = browser.steps.get(i);
        let s = simulator.steps.get(i);
        let divergence_reason: Option<String> = match (b, s) {
            (Some(bs), Some(ss)) => {
                if bs.status == EvidenceStepStatus::Unsupported
                    || ss.status == EvidenceStepStatus::Unsupported
                {
                    let label = bs
                        .unsupported_label
                        .as_deref()
                        .or(ss.unsupported_label.as_deref())
                        .unwrap_or("unsupported_interaction");
                    if bs.status != ss.status {
                        Some(format!(
                            "surface capability mismatch at '{}' ({label}): browser={:?}, simulator={:?}",
                            bs.name, bs.status, ss.status
                        ))
                    } else {
                        None
                    }
                } else if let Some(reason) = unverified_outcome_reason(bs, EvidenceSurface::Browser)
                {
                    Some(reason)
                } else if let Some(reason) =
                    unverified_outcome_reason(ss, EvidenceSurface::Simulator)
                {
                    Some(reason)
                } else if bs.status != ss.status {
                    Some(format!(
                        "step '{}' status diverged: browser={:?}, simulator={:?}",
                        bs.name, bs.status, ss.status
                    ))
                } else if bs.status == EvidenceStepStatus::Diverged
                    || bs.status == EvidenceStepStatus::Failed
                {
                    Some(format!(
                        "step '{}' failed or diverged on both surfaces ({:?})",
                        bs.name, bs.status
                    ))
                } else if let Some(exp) = bs.expected_state.as_deref().filter(|e| !e.is_empty()) {
                    if bs.actual_state.as_deref() != Some(exp) {
                        Some(format!(
                            "step '{}' browser outcome {:?} did not match expected_state '{}'",
                            bs.name, bs.actual_state, exp
                        ))
                    } else if let Some(s_exp) =
                        ss.expected_state.as_deref().filter(|e| !e.is_empty())
                    {
                        if ss.actual_state.as_deref() != Some(s_exp) {
                            Some(format!(
                                "step '{}' simulator outcome {:?} did not match expected_state '{}'",
                                ss.name, ss.actual_state, s_exp
                            ))
                        } else if bs.actual_state != ss.actual_state {
                            Some(format!(
                                "step '{}' state diverged: browser={:?} vs simulator={:?}",
                                bs.name, bs.actual_state, ss.actual_state
                            ))
                        } else {
                            None
                        }
                    } else if bs.actual_state != ss.actual_state {
                        Some(format!(
                            "step '{}' state diverged: browser={:?} vs simulator={:?}",
                            bs.name, bs.actual_state, ss.actual_state
                        ))
                    } else {
                        None
                    }
                } else if let Some(s_exp) = ss.expected_state.as_deref().filter(|e| !e.is_empty()) {
                    if ss.actual_state.as_deref() != Some(s_exp) {
                        Some(format!(
                            "step '{}' simulator outcome {:?} did not match expected_state '{}'",
                            ss.name, ss.actual_state, s_exp
                        ))
                    } else if bs.actual_state != ss.actual_state {
                        Some(format!(
                            "step '{}' state diverged: browser={:?} vs simulator={:?}",
                            bs.name, bs.actual_state, ss.actual_state
                        ))
                    } else {
                        None
                    }
                } else if bs.actual_state != ss.actual_state {
                    Some(format!(
                        "step '{}' state diverged: browser={:?} vs simulator={:?}",
                        bs.name, bs.actual_state, ss.actual_state
                    ))
                } else {
                    None
                }
            }
            (Some(bs), None) => Some(format!(
                "step '{}' executed in browser but missing in simulator replay",
                bs.name
            )),
            (None, Some(ss)) => Some(format!(
                "step '{}' executed in simulator but missing in browser replay",
                ss.name
            )),
            (None, None) => None,
        };

        if let Some(reason) = divergence_reason {
            let mut combined_redactions = Vec::new();
            combined_redactions.extend(browser.redactions.clone());
            combined_redactions.extend(simulator.redactions.clone());
            let step_name = b
                .map(|x| x.name.clone())
                .or_else(|| s.map(|x| x.name.clone()))
                .unwrap_or_else(|| format!("step-{i}"));
            let action = b
                .map(|x| x.action.clone())
                .or_else(|| s.map(|x| x.action.clone()))
                .unwrap_or_else(|| "unknown".into());
            first_divergent_step = Some(DivergentStep {
                step_index: i,
                step_name,
                action,
                artifact_version_id: browser.version_id.clone(),
                artifact_version_seq: browser.version_seq,
                browser_status: b.map(|x| x.status).unwrap_or(EvidenceStepStatus::Failed),
                simulator_status: s.map(|x| x.status).unwrap_or(EvidenceStepStatus::Failed),
                reason,
                browser_viewport: b
                    .and_then(|x| x.viewport.clone())
                    .unwrap_or_else(|| browser.viewport.clone()),
                simulator_viewport: s
                    .and_then(|x| x.viewport.clone())
                    .unwrap_or_else(|| simulator.viewport.clone()),
                browser_evidence_sha256: b
                    .and_then(|x| x.screenshot_sha256.clone())
                    .or_else(|| browser.image_sha256.clone()),
                simulator_evidence_sha256: s
                    .and_then(|x| x.screenshot_sha256.clone())
                    .or_else(|| simulator.image_sha256.clone()),
                masked: browser.masked || simulator.masked,
                redactions: combined_redactions,
            });
            break;
        }
    }

    let total_redactions = browser.redactions.len() + simulator.redactions.len();
    ReplayComparisonReport {
        artifact_id: browser.artifact_id.clone(),
        fixture_id: browser.fixture_id.clone(),
        browser_evidence_id: browser.id.clone(),
        simulator_evidence_id: simulator.id.clone(),
        version_id: browser.version_id.clone(),
        version_seq: browser.version_seq,
        browser_viewport: browser.viewport.clone(),
        simulator_viewport: simulator.viewport.clone(),
        matched: first_divergent_step.is_none(),
        first_divergent_step,
        unsupported_interactions,
        masked: browser.masked || simulator.masked,
        total_redactions,
        compared_at: Utc::now(),
    }
}

// ---------------------------------------------------------------------------
// File-backed evidence storage
// ---------------------------------------------------------------------------

fn evidence_dir(data_dir: &Path, artifact_id: &str) -> PathBuf {
    data_dir
        .join(crate::service::DESIGN_DIR)
        .join(artifact_id)
        .join("evidence")
}

fn validate_id_segment(id: &str) -> Result<()> {
    if id.is_empty()
        || id.contains('/')
        || id.contains('\\')
        || id.contains("..")
        || id.contains('\0')
    {
        return Err(Error::Invalid(format!("invalid evidence id '{id}'")));
    }
    Ok(())
}

pub async fn save_evidence_record(data_dir: &Path, rec: &ReviewEvidenceRecord) -> Result<()> {
    validate_id_segment(&rec.artifact_id)?;
    validate_id_segment(&rec.id)?;
    let dir = evidence_dir(data_dir, &rec.artifact_id);
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| Error::Internal(format!("create evidence dir: {e}")))?;
    let path = dir.join(format!("{}.json", rec.id));
    let tmp = dir.join(format!("{}.json.tmp", rec.id));
    let bytes = serde_json::to_vec_pretty(rec)
        .map_err(|e| Error::Internal(format!("serialize evidence: {e}")))?;
    tokio::fs::write(&tmp, bytes)
        .await
        .map_err(|e| Error::Internal(format!("write evidence: {e}")))?;
    tokio::fs::rename(&tmp, &path)
        .await
        .map_err(|e| Error::Internal(format!("rename evidence: {e}")))?;
    Ok(())
}

pub async fn load_evidence_record(
    data_dir: &Path,
    artifact_id: &str,
    evidence_id: &str,
) -> Result<ReviewEvidenceRecord> {
    validate_id_segment(artifact_id)?;
    validate_id_segment(evidence_id)?;
    let path = evidence_dir(data_dir, artifact_id).join(format!("{evidence_id}.json"));
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|_| Error::NotFound(format!("review evidence {evidence_id}")))?;
    serde_json::from_slice(&bytes)
        .map_err(|e| Error::Internal(format!("parse evidence {evidence_id}: {e}")))
}

pub async fn list_evidence_records(
    data_dir: &Path,
    artifact_id: &str,
) -> Result<Vec<ReviewEvidenceRecord>> {
    validate_id_segment(artifact_id)?;
    let dir = evidence_dir(data_dir, artifact_id);
    let mut rd = match tokio::fs::read_dir(&dir).await {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(Error::Internal(format!("read evidence dir: {e}"))),
    };
    let mut out = Vec::new();
    while let Some(entry) = rd
        .next_entry()
        .await
        .map_err(|e| Error::Internal(format!("list evidence: {e}")))?
    {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        if let Ok(bytes) = tokio::fs::read(&path).await {
            if let Ok(rec) = serde_json::from_slice::<ReviewEvidenceRecord>(&bytes) {
                out.push(rec);
            }
        }
    }
    out.sort_by_key(|record| std::cmp::Reverse(record.captured_at));
    Ok(out)
}

// ---------------------------------------------------------------------------
// HTTP routes
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct AttachEvidenceReq {
    /// Target version id or selector; defaults to approved version, else head.
    #[serde(default)]
    pub version_id: Option<String>,
    pub surface: EvidenceSurface,
    pub fixture_id: String,
    #[serde(default)]
    pub fixture_version: Option<String>,
    pub device_profile: EvidenceDeviceProfile,
    pub viewport: EvidenceViewport,
    #[serde(default)]
    pub url: Option<String>,
    /// Optional base64-encoded screenshot bytes (stored in BlobStore and hashed).
    #[serde(default)]
    pub image_b64: Option<String>,
    /// Precomputed SHA-256 hex digest when image bytes are stored externally.
    #[serde(default)]
    pub image_sha256: Option<String>,
    #[serde(default)]
    pub image_mime: Option<String>,
    #[serde(default)]
    pub captured_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub masked: bool,
    #[serde(default)]
    pub redactions: Vec<EvidenceRedaction>,
    #[serde(default)]
    pub masked_regions: Vec<EvidenceMaskRegion>,
    #[serde(default)]
    pub reproducibility: Option<Value>,
    #[serde(default)]
    pub steps: Vec<EvidenceStepRecord>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ListEvidenceQuery {
    #[serde(default)]
    pub fixture_id: Option<String>,
    #[serde(default)]
    pub version_id: Option<String>,
    #[serde(default)]
    pub surface: Option<EvidenceSurface>,
}

#[derive(Debug, Deserialize)]
pub struct CompareEvidenceReq {
    pub browser_evidence_id: Id,
    pub simulator_evidence_id: Id,
}

struct EvErr(Error);

impl From<Error> for EvErr {
    fn from(e: Error) -> Self {
        EvErr(e)
    }
}

impl IntoResponse for EvErr {
    fn into_response(self) -> Response {
        let status = match &self.0 {
            Error::NotFound(_) => StatusCode::NOT_FOUND,
            Error::Unauthorized => StatusCode::UNAUTHORIZED,
            Error::Forbidden(_) => StatusCode::FORBIDDEN,
            Error::Conflict(_) => StatusCode::CONFLICT,
            Error::Invalid(_) => StatusCode::BAD_REQUEST,
            Error::PayloadTooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
            Error::UnsupportedMedia(_) => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Error::Upstream(_) => StatusCode::BAD_GATEWAY,
            Error::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        (status, Json(crate::mirror::problem(&self.0))).into_response()
    }
}

type EvResult<T> = std::result::Result<T, EvErr>;

#[derive(Deserialize)]
struct IdPath {
    id: Id,
}

pub fn routes() -> Router<Arc<dyn DesignCtx>> {
    Router::new()
        .route(
            "/design/artifacts/{id}/evidence",
            get(list_evidence_route).post(attach_evidence_route),
        )
        .route(
            "/design/artifacts/{id}/evidence/compare",
            post(compare_evidence_route),
        )
}

async fn attach_evidence_route(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    AxumPath(IdPath { id }): AxumPath<IdPath>,
    Json(req): Json<AttachEvidenceReq>,
) -> EvResult<Response> {
    let svc = ctx.design();
    let mut art = svc.store().require_artifact(&id).await?;
    ctx.roles()
        .check(&user, &art.workspace_id, WorkspaceRole::Editor)
        .await?;

    let fixture_id = req.fixture_id.trim().to_string();
    if fixture_id.is_empty() {
        return Err(EvErr(Error::Invalid("fixture_id must not be empty".into())));
    }

    let ver = match req.version_id.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(sel) => svc.resolve_version(&art, sel).await?,
        None => {
            let vid = art
                .approved_version_id
                .clone()
                .or_else(|| art.head_version_id.clone())
                .ok_or_else(|| {
                    Error::Conflict(format!("design artifact {} has no versions yet", art.id))
                })?;
            svc.store()
                .get_version(&vid)
                .await?
                .ok_or_else(|| Error::NotFound(format!("design version {vid}")))?
        }
    };

    let mut redactions = req.redactions;
    let (image_sha256, image_bytes_len, pixel_masked) = if let Some(raw_b64) = req
        .image_b64
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let clean = raw_b64.split_once(',').map(|(_, r)| r).unwrap_or(raw_b64);
        let raw_bytes = base64::engine::general_purpose::STANDARD
            .decode(clean)
            .map_err(|e| Error::Invalid(format!("invalid image_b64: {e}")))?;
        if raw_bytes.len() > MAX_EVIDENCE_IMAGE_BYTES {
            return Err(EvErr(Error::PayloadTooLarge(
                "evidence screenshot exceeds 16 MiB limit".into(),
            )));
        }
        let (final_bytes, did_mask) = if !req.masked_regions.is_empty() {
            // Apply actual pixel-level redaction BEFORE hashing or storing.
            // Reject the request if the image cannot be decoded/redacted.
            let masked_png = mask_png_regions(&raw_bytes, &req.masked_regions)?;
            for r in &req.masked_regions {
                redactions.push(EvidenceRedaction {
                    field: format!("image.region.{}", r.label),
                    mask_kind: "pixel_mask".into(),
                    reason: format!(
                        "redacted {}x{} pixel region at ({},{}) ({})",
                        r.width, r.height, r.x, r.y, r.reason
                    ),
                });
            }
            (masked_png, true)
        } else {
            (raw_bytes, false)
        };
        let sha = hex::encode(Sha256::digest(&final_bytes));
        let stored_sha = svc.blobs().put(&final_bytes).await?;
        debug_assert_eq!(sha, stored_sha);
        (Some(stored_sha), Some(final_bytes.len() as u64), did_mask)
    } else if !req.masked_regions.is_empty() && !req.masked {
        return Err(EvErr(Error::Invalid(
            "masked_regions requires image_b64 so pixels can be redacted before storage (or an already-masked record)".into(),
        )));
    } else {
        let fallback_sha = req.image_sha256.or_else(|| {
            req.steps
                .iter()
                .rev()
                .find_map(|s| s.screenshot_sha256.clone())
        });
        (fallback_sha, None, false)
    };

    let mut rec = ReviewEvidenceRecord {
        id: new_id(),
        artifact_id: art.id.clone(),
        version_id: ver.id.clone(),
        version_seq: ver.seq,
        surface: req.surface,
        fixture_id,
        fixture_version: req.fixture_version,
        device_profile: req.device_profile,
        viewport: req.viewport,
        url: req.url,
        image_sha256,
        image_mime: req.image_mime.or_else(|| Some("image/png".into())),
        image_bytes_len,
        captured_at: req.captured_at.unwrap_or_else(Utc::now),
        masked: req.masked || pixel_masked,
        redactions,
        masked_regions: req.masked_regions,
        reproducibility: req.reproducibility.unwrap_or_else(|| json!({})),
        steps: req.steps,
        created_by: user.id.clone(),
    };
    sanitize_evidence(&mut rec);

    save_evidence_record(svc.data_dir(), &rec).await?;

    // Maintain a compact evidence index inside `artifact.meta["review_evidence"]`.
    let mut entries: Vec<Value> = art
        .meta
        .get("review_evidence")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    entries.insert(
        0,
        json!({
            "id": rec.id,
            "surface": rec.surface,
            "fixture_id": rec.fixture_id,
            "version_id": rec.version_id,
            "version_seq": rec.version_seq,
            "viewport": format!("{}x{}", rec.viewport.width, rec.viewport.height),
            "image_sha256": rec.image_sha256,
            "masked": rec.masked,
            "captured_at": rec.captured_at,
        }),
    );
    entries.truncate(MAX_META_EVIDENCE_ENTRIES);
    merge_meta(&mut art.meta, json!({ "review_evidence": entries }))?;
    art.meta = bound_json(art.meta, MAX_META_BYTES, "meta")?;
    svc.store().write_artifact_meta(&art).await?;

    Ok((StatusCode::CREATED, Json(rec)).into_response())
}

async fn list_evidence_route(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    AxumPath(IdPath { id }): AxumPath<IdPath>,
    Query(q): Query<ListEvidenceQuery>,
) -> EvResult<Response> {
    let svc = ctx.design();
    let art = svc.store().require_artifact(&id).await?;
    ctx.roles()
        .check(&user, &art.workspace_id, WorkspaceRole::Viewer)
        .await?;
    let mut list = list_evidence_records(svc.data_dir(), &art.id).await?;
    if let Some(fid) = q.fixture_id.as_deref() {
        list.retain(|r| r.fixture_id == fid);
    }
    if let Some(vid) = q.version_id.as_deref() {
        list.retain(|r| r.version_id == vid);
    }
    if let Some(surface) = q.surface {
        list.retain(|r| r.surface == surface);
    }
    Ok(Json(list).into_response())
}

async fn compare_evidence_route(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    AxumPath(IdPath { id }): AxumPath<IdPath>,
    Json(req): Json<CompareEvidenceReq>,
) -> EvResult<Response> {
    let svc = ctx.design();
    let art = svc.store().require_artifact(&id).await?;
    ctx.roles()
        .check(&user, &art.workspace_id, WorkspaceRole::Viewer)
        .await?;
    let browser = load_evidence_record(svc.data_dir(), &art.id, &req.browser_evidence_id).await?;
    let simulator =
        load_evidence_record(svc.data_dir(), &art.id, &req.simulator_evidence_id).await?;
    validate_comparable_replays(&browser, &simulator)?;
    let report = compare_surface_replays(&browser, &simulator);
    Ok(Json(report).into_response())
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_signin_evidence(
        surface: EvidenceSurface,
        viewport: EvidenceViewport,
        submit_status: EvidenceStepStatus,
        submit_state: &str,
        hover_status: EvidenceStepStatus,
        hover_label: Option<&str>,
    ) -> ReviewEvidenceRecord {
        let mut rec = ReviewEvidenceRecord {
            id: format!("ev-{}", surface.as_str()),
            artifact_id: "art-signin".into(),
            version_id: "ver-7".into(),
            version_seq: 7,
            surface,
            fixture_id: "sign-in-v1".into(),
            fixture_version: Some("1.0".into()),
            device_profile: EvidenceDeviceProfile {
                platform: if surface == EvidenceSurface::Browser {
                    "chromium".into()
                } else {
                    "ios".into()
                },
                name: if surface == EvidenceSurface::Browser {
                    "Desktop Chrome".into()
                } else {
                    "iPhone 16 Pro".into()
                },
                os_version: Some("18.2".into()),
                runtime: None,
                appearance: Some("light".into()),
            },
            viewport: viewport.clone(),
            url: Some("https://app.example.com/signin?redirect=/home&token=secret-jwt-123".into()),
            image_sha256: Some(format!("sha-{}", surface.as_str())),
            image_mime: Some("image/png".into()),
            image_bytes_len: Some(2048),
            captured_at: Utc::now(),
            masked: false,
            redactions: vec![],
            masked_regions: vec![EvidenceMaskRegion {
                x: 24,
                y: 220,
                width: 300,
                height: 44,
                label: "password-field".into(),
                reason: "PII credential input".into(),
            }],
            reproducibility: json!({ "seed": 42, "locale": "en-US" }),
            steps: vec![
                EvidenceStepRecord {
                    index: 0,
                    name: "enter-credentials".into(),
                    action: "input_text".into(),
                    status: EvidenceStepStatus::Passed,
                    unsupported_label: None,
                    unsupported_reason: None,
                    expected_state: Some("form_filled".into()),
                    actual_state: Some("form_filled".into()),
                    screenshot_sha256: Some(format!("step0-{}", surface.as_str())),
                    viewport: Some(viewport.clone()),
                    inputs: BTreeMap::from([
                        ("username".into(), "qa@example.com".into()),
                        ("password".into(), "SuperSecret99!".into()),
                    ]),
                    sensitive: true,
                    redactions: vec![],
                },
                EvidenceStepRecord {
                    index: 1,
                    name: "hover-tooltip".into(),
                    action: "hover".into(),
                    status: hover_status,
                    unsupported_label: hover_label.map(str::to_string),
                    unsupported_reason: hover_label
                        .map(|_| "Touch-only simulator does not support pointer hover".into()),
                    expected_state: Some("tooltip_visible".into()),
                    actual_state: Some(if hover_status == EvidenceStepStatus::Passed {
                        "tooltip_visible".into()
                    } else {
                        "unsupported".into()
                    }),
                    screenshot_sha256: Some(format!("step1-{}", surface.as_str())),
                    viewport: Some(viewport.clone()),
                    inputs: BTreeMap::new(),
                    sensitive: false,
                    redactions: vec![],
                },
                EvidenceStepRecord {
                    index: 2,
                    name: "submit-signin".into(),
                    action: "tap".into(),
                    status: submit_status,
                    unsupported_label: None,
                    unsupported_reason: None,
                    expected_state: Some("dashboard_loaded".into()),
                    actual_state: Some(submit_state.into()),
                    screenshot_sha256: Some(format!("step2-{}", surface.as_str())),
                    viewport: Some(viewport),
                    inputs: BTreeMap::new(),
                    sensitive: false,
                    redactions: vec![],
                },
            ],
            created_by: "u1".into(),
        };
        sanitize_evidence(&mut rec);
        rec
    }

    #[test]
    fn compare_signin_replay_captures_first_divergent_step_version_viewport_masked_and_unsupported()
    {
        let browser = sample_signin_evidence(
            EvidenceSurface::Browser,
            EvidenceViewport {
                width: 1440,
                height: 900,
                scale: Some(2.0),
                orientation: Some("landscape".into()),
            },
            EvidenceStepStatus::Passed,
            "dashboard_loaded",
            EvidenceStepStatus::Passed,
            None,
        );
        let simulator = sample_signin_evidence(
            EvidenceSurface::Simulator,
            EvidenceViewport {
                width: 390,
                height: 844,
                scale: Some(3.0),
                orientation: Some("portrait".into()),
            },
            EvidenceStepStatus::Diverged,
            "error_banner_visible",
            EvidenceStepStatus::Unsupported,
            Some("unsupported_interaction:hover"),
        );

        // Verify password and URL token were masked automatically.
        assert_eq!(
            browser.steps[0].inputs.get("password").map(String::as_str),
            Some("[MASKED]")
        );
        assert!(
            !browser.url.as_deref().unwrap().contains("secret-jwt-123"),
            "token must be masked from URL"
        );
        assert!(browser.masked && simulator.masked);

        let report = compare_surface_replays(&browser, &simulator);
        assert!(!report.matched);
        assert_eq!(report.version_id, "ver-7");
        assert_eq!(report.version_seq, 7);
        assert_eq!(report.browser_viewport.width, 1440);
        assert_eq!(report.simulator_viewport.width, 390);
        assert!(report.masked);
        assert!(report.total_redactions >= 4);

        // First divergent step is step 1 (hover unsupported on simulator while passed in browser).
        let div = report.first_divergent_step.as_ref().unwrap();
        assert_eq!(div.step_index, 1);
        assert_eq!(div.step_name, "hover-tooltip");
        assert_eq!(div.artifact_version_id, "ver-7");
        assert_eq!(div.browser_status, EvidenceStepStatus::Passed);
        assert_eq!(div.simulator_status, EvidenceStepStatus::Unsupported);
        assert_eq!(
            div.browser_evidence_sha256.as_deref(),
            Some("step1-browser")
        );
        assert_eq!(
            div.simulator_evidence_sha256.as_deref(),
            Some("step1-simulator")
        );

        // Unsupported interaction is explicitly labeled.
        assert_eq!(report.unsupported_interactions.len(), 1);
        assert_eq!(
            report.unsupported_interactions[0].surface,
            EvidenceSurface::Simulator
        );
        assert_eq!(
            report.unsupported_interactions[0].label,
            "unsupported_interaction:hover"
        );
    }

    #[test]
    fn compare_signin_replay_detects_submit_divergence_when_earlier_steps_match() {
        let mut browser = sample_signin_evidence(
            EvidenceSurface::Browser,
            EvidenceViewport {
                width: 1280,
                height: 800,
                scale: Some(1.0),
                orientation: Some("landscape".into()),
            },
            EvidenceStepStatus::Passed,
            "dashboard_loaded",
            EvidenceStepStatus::Passed,
            None,
        );
        let mut simulator = sample_signin_evidence(
            EvidenceSurface::Simulator,
            EvidenceViewport {
                width: 390,
                height: 844,
                scale: Some(3.0),
                orientation: Some("portrait".into()),
            },
            EvidenceStepStatus::Diverged,
            "signin_error_401",
            EvidenceStepStatus::Passed,
            None,
        );
        browser.steps[1].actual_state = Some("tooltip_visible".into());
        simulator.steps[1].actual_state = Some("tooltip_visible".into());

        let report = compare_surface_replays(&browser, &simulator);
        let div = report.first_divergent_step.as_ref().unwrap();
        assert_eq!(div.step_index, 2);
        assert_eq!(div.step_name, "submit-signin");
        assert_eq!(div.browser_status, EvidenceStepStatus::Passed);
        assert_eq!(div.simulator_status, EvidenceStepStatus::Diverged);
    }

    #[test]
    fn mask_url_strips_userinfo_and_sensitive_query_params() {
        let (masked, reds) = mask_url(
            "https://alice:hunter2@auth.example.com/cb?code=abc123&next=/app&otp=999999#done",
        );
        assert!(!masked.contains("hunter2"));
        assert!(!masked.contains("abc123"));
        assert!(!masked.contains("999999"));
        assert!(masked.contains("next=/app"));
        assert!(masked.contains("#done"));
        assert_eq!(reds.len(), 3);
    }

    #[tokio::test]
    async fn evidence_http_routes_attach_mask_and_compare_browser_vs_simulator() {
        use axum::body::Body;
        use axum::http::{Method, Request};
        use http_body_util::BodyExt;
        use otto_core::auth::{BoxFuture, RoleChecker};
        use otto_core::domain::User;
        use tower::ServiceExt;

        struct Allow;
        impl RoleChecker for Allow {
            fn check<'a>(
                &'a self,
                _user: &'a User,
                _workspace_id: &'a Id,
                _min: WorkspaceRole,
            ) -> BoxFuture<'a, otto_core::Result<()>> {
                Box::pin(async { Ok(()) })
            }
        }
        #[derive(Clone)]
        struct Ctx {
            pool: otto_state::DbPool,
            dir: Arc<tempfile::TempDir>,
            roles: Arc<dyn RoleChecker>,
        }
        impl DesignCtx for Ctx {
            fn design(&self) -> crate::DesignService {
                crate::DesignService::new(self.pool.clone(), self.dir.path(), None)
            }
            fn roles(&self) -> &Arc<dyn RoleChecker> {
                &self.roles
            }
        }

        let ctx = Ctx {
            pool: otto_state::db::test_pool().await,
            dir: Arc::new(tempfile::tempdir().unwrap()),
            roles: Arc::new(Allow),
        };
        let user = User {
            id: "u1".into(),
            username: "u1".into(),
            display_name: "U1".into(),
            is_root: false,
            disabled: false,
            created_at: Utc::now(),
        };
        let app = crate::http::router(Arc::new(ctx)).layer(Extension(AuthUser(user)));
        let call = |method: Method, uri: &str, body: Option<Value>| {
            let app = app.clone();
            let uri = uri.to_string();
            async move {
                let mut req = Request::builder().method(method).uri(uri);
                let b = match body {
                    Some(v) => {
                        req = req.header("content-type", "application/json");
                        Body::from(v.to_string())
                    }
                    None => Body::empty(),
                };
                let resp = app.oneshot(req.body(b).unwrap()).await.unwrap();
                let st = resp.status();
                let bytes = resp.into_body().collect().await.unwrap().to_bytes();
                (
                    st,
                    serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null),
                )
            }
        };

        let (st, created) = call(
            Method::POST,
            "/design/artifacts",
            Some(json!({ "workspace_id": "w1", "format": "html", "studio": "frames", "title": "Sign In", "content": "<form></form>" })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        let aid = created["artifact"]["id"].as_str().unwrap().to_string();

        let png_b64 = base64::engine::general_purpose::STANDARD.encode(b"\x89PNG\r\n\x1a\nbrowser");
        let (st, b_ev) = call(
            Method::POST,
            &format!("/design/artifacts/{aid}/evidence"),
            Some(json!({
                "surface": "browser",
                "fixture_id": "sign-in",
                "device_profile": { "platform": "chromium", "name": "Chrome Desktop" },
                "viewport": { "width": 1440, "height": 900, "scale": 2.0 },
                "url": "https://app.example.com/signin?token=raw-secret-token",
                "image_b64": png_b64,
                "steps": [
                    { "index": 0, "name": "fill-password", "action": "input_text", "status": "passed", "sensitive": true, "inputs": { "password": "MyPassword123!" } },
                    { "index": 1, "name": "hover-help", "action": "hover", "status": "passed" }
                ]
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{b_ev}");
        assert_eq!(b_ev["masked"], true);
        assert_eq!(b_ev["steps"][0]["inputs"]["password"], "[MASKED]");
        assert!(!b_ev["url"].as_str().unwrap().contains("raw-secret-token"));
        assert!(b_ev["image_sha256"].as_str().unwrap().len() == 64);

        let sim_b64 = base64::engine::general_purpose::STANDARD.encode(b"\x89PNG\r\n\x1a\nsim");
        let (st, s_ev) = call(
            Method::POST,
            &format!("/design/artifacts/{aid}/evidence"),
            Some(json!({
                "surface": "simulator",
                "fixture_id": "sign-in",
                "device_profile": { "platform": "ios", "name": "iPhone 16 Pro", "os_version": "18.2" },
                "viewport": { "width": 390, "height": 844, "scale": 3.0, "orientation": "portrait" },
                "url": "myapp://signin?token=raw-secret-token",
                "image_b64": sim_b64,
                "steps": [
                    { "index": 0, "name": "fill-password", "action": "input_text", "status": "passed", "sensitive": true, "inputs": { "password": "MyPassword123!" } },
                    { "index": 1, "name": "hover-help", "action": "hover", "status": "unsupported" }
                ]
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{s_ev}");
        assert_eq!(
            s_ev["steps"][1]["unsupported_label"],
            "unsupported_interaction:hover"
        );

        let (st, list) = call(
            Method::GET,
            &format!("/design/artifacts/{aid}/evidence?fixture_id=sign-in"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(list.as_array().unwrap().len(), 2);

        let (st, cmp) = call(
            Method::POST,
            &format!("/design/artifacts/{aid}/evidence/compare"),
            Some(json!({
                "browser_evidence_id": b_ev["id"],
                "simulator_evidence_id": s_ev["id"]
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{cmp}");
        assert_eq!(cmp["matched"], false);
        assert_eq!(cmp["first_divergent_step"]["step_index"], 1);
        assert_eq!(cmp["first_divergent_step"]["step_name"], "hover-help");
        assert_eq!(
            cmp["unsupported_interactions"][0]["label"],
            "unsupported_interaction:hover"
        );

        // Identity mismatch checks: comparing same ID against itself must fail with 400.
        let (st, _) = call(
            Method::POST,
            &format!("/design/artifacts/{aid}/evidence/compare"),
            Some(json!({
                "browser_evidence_id": b_ev["id"],
                "simulator_evidence_id": b_ev["id"]
            })),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // Different fixture_id must fail with 400.
        let (st, other_fix) = call(
            Method::POST,
            &format!("/design/artifacts/{aid}/evidence"),
            Some(json!({
                "surface": "simulator",
                "fixture_id": "checkout",
                "device_profile": { "platform": "ios", "name": "iPhone 16 Pro" },
                "viewport": { "width": 390, "height": 844 },
                "steps": []
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        let (st, _) = call(
            Method::POST,
            &format!("/design/artifacts/{aid}/evidence/compare"),
            Some(json!({
                "browser_evidence_id": b_ev["id"],
                "simulator_evidence_id": other_fix["id"]
            })),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // Different artifact version must fail with 400.
        let (st, _) = call(
            Method::POST,
            &format!("/design/artifacts/{aid}/versions"),
            Some(json!({ "content": "<form data-v='2'></form>", "message": "v2" })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        let (st, v2_sim) = call(
            Method::POST,
            &format!("/design/artifacts/{aid}/evidence"),
            Some(json!({
                "surface": "simulator",
                "fixture_id": "sign-in",
                "version_id": "v2",
                "device_profile": { "platform": "ios", "name": "iPhone 16 Pro" },
                "viewport": { "width": 390, "height": 844 },
                "steps": []
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        let (st, _) = call(
            Method::POST,
            &format!("/design/artifacts/{aid}/evidence/compare"),
            Some(json!({
                "browser_evidence_id": b_ev["id"],
                "simulator_evidence_id": v2_sim["id"]
            })),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // Corrupt image bytes with masked_regions MUST be rejected (400), never stored unmasked!
        let (st, _) = call(
            Method::POST,
            &format!("/design/artifacts/{aid}/evidence"),
            Some(json!({
                "surface": "simulator",
                "fixture_id": "sign-in",
                "device_profile": { "platform": "ios", "name": "iPhone 16 Pro" },
                "viewport": { "width": 390, "height": 844 },
                "image_b64": base64::engine::general_purpose::STANDARD.encode(b"not-a-real-png"),
                "masked_regions": [{ "x": 0, "y": 0, "width": 10, "height": 10, "label": "password", "reason": "PII" }],
                "steps": []
            })),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    #[test]
    fn pixel_masking_redacts_password_region_and_preserves_outside_pixels() {
        // Build a 16x16 PNG: green (0,255,0,255) everywhere except red (255,0,0,255)
        // in the password region (x=4..12, y=6..10).
        let (w, h) = (16u32, 16u32);
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 4) as usize;
                if (4..12).contains(&x) && (6..10).contains(&y) {
                    rgba[idx..idx + 4].copy_from_slice(&[255, 0, 0, 255]);
                } else {
                    rgba[idx..idx + 4].copy_from_slice(&[0, 255, 0, 255]);
                }
            }
        }
        let raw_png = encode_png_rgba(w, h, &rgba).unwrap();
        let masked_png = mask_png_regions(
            &raw_png,
            &[EvidenceMaskRegion {
                x: 4,
                y: 6,
                width: 8,
                height: 4,
                label: "password-field".into(),
                reason: "PII credential".into(),
            }],
        )
        .unwrap();

        assert_ne!(
            Sha256::digest(&raw_png),
            Sha256::digest(&masked_png),
            "redacted PNG digest must differ from raw unmasked image"
        );
        let decoded = decode_png_rgba(&masked_png).unwrap();
        assert_eq!((decoded.width, decoded.height), (w, h));
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 4) as usize;
                let px = &decoded.rgba[idx..idx + 4];
                if (4..12).contains(&x) && (6..10).contains(&y) {
                    assert_eq!(
                        px,
                        &[0, 0, 0, 255],
                        "pixel ({x},{y}) inside region must be redacted"
                    );
                } else {
                    assert_eq!(
                        px,
                        &[0, 255, 0, 255],
                        "pixel ({x},{y}) outside region must be intact"
                    );
                }
            }
        }

        // Unredactable bytes must fail closed.
        assert!(mask_png_regions(
            b"not-a-png",
            &[EvidenceMaskRegion {
                x: 0,
                y: 0,
                width: 4,
                height: 4,
                label: "password".into(),
                reason: "PII".into(),
            }]
        )
        .is_err());
    }

    #[test]
    fn compare_rejects_dispatch_only_ack_and_detects_real_signin_divergence() {
        let vp_b = EvidenceViewport {
            width: 1440,
            height: 900,
            scale: Some(2.0),
            orientation: Some("landscape".into()),
        };
        let vp_s = EvidenceViewport {
            width: 390,
            height: 844,
            scale: Some(3.0),
            orientation: Some("portrait".into()),
        };

        // 1. Successful sign-in on both surfaces with real observed application outcome -> matched.
        let mut ok_b = sample_signin_evidence(
            EvidenceSurface::Browser,
            vp_b.clone(),
            EvidenceStepStatus::Passed,
            "dashboard_loaded",
            EvidenceStepStatus::Passed,
            None,
        );
        let mut ok_s = sample_signin_evidence(
            EvidenceSurface::Simulator,
            vp_s.clone(),
            EvidenceStepStatus::Passed,
            "dashboard_loaded",
            EvidenceStepStatus::Passed,
            None,
        );
        ok_b.steps[1].actual_state = Some("tooltip_visible".into());
        ok_s.steps[1].actual_state = Some("tooltip_visible".into());
        ok_b.steps[2].expected_state = Some("dashboard_loaded".into());
        ok_s.steps[2].expected_state = Some("dashboard_loaded".into());
        assert!(validate_comparable_replays(&ok_b, &ok_s).is_ok());
        let ok_rep = compare_surface_replays(&ok_b, &ok_s);
        assert!(ok_rep.matched, "{:?}", ok_rep.first_divergent_step);

        // 2. Simulator only records dispatch acknowledgement ("tapped") for expected_state "dashboard_loaded"
        //    -> must NOT report matched; must label unsupported_outcome_check!
        let mut ack_s = ok_s.clone();
        ack_s.steps[2].status = EvidenceStepStatus::Passed;
        ack_s.steps[2].actual_state = Some("tapped".into());
        let ack_rep = compare_surface_replays(&ok_b, &ack_s);
        assert!(
            !ack_rep.matched,
            "dispatch-only ack must not pass outcome comparison"
        );
        assert_eq!(ack_rep.first_divergent_step.as_ref().unwrap().step_index, 2);
        assert!(ack_rep
            .unsupported_interactions
            .iter()
            .any(|u| u.label == "unsupported_outcome_check"
                && u.surface == EvidenceSurface::Simulator));

        // 3. Real failed sign-in: simulator observes "signin_screen" instead of "dashboard_loaded".
        let mut fail_s = ok_s.clone();
        fail_s.steps[2].status = EvidenceStepStatus::Passed;
        fail_s.steps[2].actual_state = Some("signin_screen".into());
        let fail_rep = compare_surface_replays(&ok_b, &fail_s);
        assert!(!fail_rep.matched);
        let div = fail_rep.first_divergent_step.as_ref().unwrap();
        assert_eq!(div.step_index, 2);
        assert_eq!(div.step_name, "submit-signin");
        assert!(div.reason.contains("dashboard_loaded") || div.reason.contains("signin_screen"));
    }

    #[tokio::test]
    async fn simulator_replay_verified_screenshot_matches_browser_and_unverified_or_mismatched_diverges(
    ) {
        use axum::body::Body;
        use axum::http::{Method, Request};
        use http_body_util::BodyExt;
        use otto_core::auth::{BoxFuture, RoleChecker};
        use otto_core::domain::User;
        use tower::ServiceExt;

        struct Allow;
        impl RoleChecker for Allow {
            fn check<'a>(
                &'a self,
                _user: &'a User,
                _workspace_id: &'a Id,
                _min: WorkspaceRole,
            ) -> BoxFuture<'a, otto_core::Result<()>> {
                Box::pin(async { Ok(()) })
            }
        }
        #[derive(Clone)]
        struct Ctx {
            pool: otto_state::DbPool,
            dir: Arc<tempfile::TempDir>,
            roles: Arc<dyn RoleChecker>,
        }
        impl DesignCtx for Ctx {
            fn design(&self) -> crate::DesignService {
                crate::DesignService::new(self.pool.clone(), self.dir.path(), None)
            }
            fn roles(&self) -> &Arc<dyn RoleChecker> {
                &self.roles
            }
        }

        let ctx = Ctx {
            pool: otto_state::db::test_pool().await,
            dir: Arc::new(tempfile::tempdir().unwrap()),
            roles: Arc::new(Allow),
        };
        let user = User {
            id: "u1".into(),
            username: "u1".into(),
            display_name: "U1".into(),
            is_root: false,
            disabled: false,
            created_at: Utc::now(),
        };
        let app = crate::http::router(Arc::new(ctx)).layer(Extension(AuthUser(user)));
        let call = |method: Method, uri: &str, body: Option<Value>| {
            let app = app.clone();
            let uri = uri.to_string();
            async move {
                let mut req = Request::builder().method(method).uri(uri);
                let b = match body {
                    Some(v) => {
                        req = req.header("content-type", "application/json");
                        Body::from(v.to_string())
                    }
                    None => Body::empty(),
                };
                let resp = app.oneshot(req.body(b).unwrap()).await.unwrap();
                let st = resp.status();
                let bytes = resp.into_body().collect().await.unwrap().to_bytes();
                (
                    st,
                    serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null),
                )
            }
        };

        let (st, created) = call(
            Method::POST,
            "/design/artifacts",
            Some(json!({
                "workspace_id": "w1",
                "format": "html",
                "studio": "frames",
                "title": "Sign In Flow",
                "content": "<form><input type='password'/></form>"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        let aid = created["artifact"]["id"].as_str().unwrap().to_string();

        // Build a real PNG and mask it on the browser side too.
        let rgba = [40, 180, 90, 255].repeat(16 * 16);
        let browser_png = encode_png_rgba(16, 16, &rgba).unwrap();
        let browser_b64 = base64::engine::general_purpose::STANDARD.encode(&browser_png);
        let mask_region = json!({
            "x": 2,
            "y": 4,
            "width": 10,
            "height": 4,
            "label": "password-field",
            "reason": "PII credential input"
        });

        let browser_steps = json!([
            { "index": 0, "name": "open-signin", "action": "open_url", "status": "passed", "expected_state": "url_opened", "actual_state": "url_opened" },
            { "index": 1, "name": "enter-email", "action": "input_text", "status": "passed", "expected_state": "text_entered", "actual_state": "text_entered", "inputs": { "email": "qa@example.com" } },
            { "index": 2, "name": "enter-password", "action": "input_text", "status": "passed", "expected_state": "text_entered", "actual_state": "text_entered", "sensitive": true, "inputs": { "password": "hunter2-secret" } },
            { "index": 3, "name": "tap-submit", "action": "tap", "status": "passed", "expected_state": "tapped", "actual_state": "tapped" },
            { "index": 4, "name": "assert-signin-screen", "action": "capture_screen", "status": "passed", "expected_state": "dashboard_loaded", "actual_state": "dashboard_loaded", "screenshot_sha256": "browser-masked-sha" }
        ]);
        let (st, b_ev) = call(
            Method::POST,
            &format!("/design/artifacts/{aid}/evidence"),
            Some(json!({
                "surface": "browser",
                "fixture_id": "sign-in-assertion",
                "fixture_version": "1.0",
                "device_profile": { "platform": "chromium", "name": "Desktop Chrome" },
                "viewport": { "width": 1440, "height": 900, "scale": 2.0, "orientation": "landscape" },
                "image_b64": browser_b64,
                "masked_regions": [mask_region],
                "steps": browser_steps
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        assert_eq!(b_ev["masked"], true);

        let masked_sim_sha = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let sim_payload = |step4_status: &str, step4_actual: &str| {
            json!({
                "evidence_id": "sim-replay-1",
                "surface": "simulator",
                "fixture_id": "sign-in-assertion",
                "fixture_version": "1.0",
                "device_profile": { "platform": "ios", "name": "iPhone 16 Pro", "os_version": "18.2", "appearance": "light" },
                "viewport": { "width": 390, "height": 844, "scale": 3.0, "orientation": "portrait" },
                "masked": true,
                "redactions": [
                    { "field": "step[2].inputs.password", "mask_kind": "input", "reason": "step marked sensitive" },
                    { "field": "step[4].image.region.password-field", "mask_kind": "pixel_region", "reason": "PII credential input" }
                ],
                "masked_regions": [mask_region],
                "steps": [
                    { "index": 0, "name": "open-signin", "action": "open_url", "status": "passed", "expected_state": "url_opened", "actual_state": "url_opened" },
                    { "index": 1, "name": "enter-email", "action": "input_text", "status": "passed", "expected_state": "text_entered", "actual_state": "text_entered", "inputs": { "email": "qa@example.com" } },
                    { "index": 2, "name": "enter-password", "action": "input_text", "status": "passed", "expected_state": "text_entered", "actual_state": "text_entered", "sensitive": true, "inputs": { "password": "[MASKED]" } },
                    { "index": 3, "name": "tap-submit", "action": "tap", "status": "passed", "expected_state": "tapped", "actual_state": "tapped" },
                    { "index": 4, "name": "assert-signin-screen", "action": "capture_screen", "status": step4_status, "expected_state": "dashboard_loaded", "actual_state": step4_actual, "screenshot_sha256": masked_sim_sha }
                ]
            })
        };

        // 1. Passing simulator fixture (verified screenshot -> actual_state = "dashboard_loaded", digest in screenshot_sha256).
        let (st, s_pass) = call(
            Method::POST,
            &format!("/design/artifacts/{aid}/evidence"),
            Some(sim_payload("passed", "dashboard_loaded")),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        assert_eq!(s_pass["image_sha256"], masked_sim_sha);
        assert_eq!(s_pass["steps"][4]["screenshot_sha256"], masked_sim_sha);
        let (st, cmp_pass) = call(
            Method::POST,
            &format!("/design/artifacts/{aid}/evidence/compare"),
            Some(json!({
                "browser_evidence_id": b_ev["id"],
                "simulator_evidence_id": s_pass["id"]
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(
            cmp_pass["matched"], true,
            "verified passing screenshot must match browser: {cmp_pass}"
        );
        assert!(cmp_pass["first_divergent_step"].is_null());
        assert_eq!(cmp_pass["masked"], true);

        // 2. Failing simulator fixture (mismatched screenshot -> status = diverged, actual_state = screen_sha_mismatch:<sha>).
        let (st, s_fail) = call(
            Method::POST,
            &format!("/design/artifacts/{aid}/evidence"),
            Some(sim_payload(
                "diverged",
                &format!("screen_sha_mismatch:{masked_sim_sha}"),
            )),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        let (st, cmp_fail) = call(
            Method::POST,
            &format!("/design/artifacts/{aid}/evidence/compare"),
            Some(json!({
                "browser_evidence_id": b_ev["id"],
                "simulator_evidence_id": s_fail["id"]
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(cmp_fail["matched"], false);
        assert_eq!(cmp_fail["first_divergent_step"]["step_index"], 4);
        assert_eq!(
            cmp_fail["first_divergent_step"]["step_name"],
            "assert-signin-screen"
        );
        assert_eq!(
            cmp_fail["first_divergent_step"]["simulator_status"],
            "diverged"
        );
        assert_eq!(
            cmp_fail["first_divergent_step"]["simulator_evidence_sha256"],
            masked_sim_sha
        );
        assert_eq!(cmp_fail["first_divergent_step"]["masked"], true);

        // 3. Unverified screenshot capture (no expected_sha256 -> actual_state = screen_captured:<sha>)
        //    must STILL diverge against expected_state = "dashboard_loaded".
        let (st, s_unverified) = call(
            Method::POST,
            &format!("/design/artifacts/{aid}/evidence"),
            Some(sim_payload(
                "passed",
                &format!("screen_captured:{masked_sim_sha}"),
            )),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        let (st, cmp_unverified) = call(
            Method::POST,
            &format!("/design/artifacts/{aid}/evidence/compare"),
            Some(json!({
                "browser_evidence_id": b_ev["id"],
                "simulator_evidence_id": s_unverified["id"]
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(cmp_unverified["matched"], false);
        assert_eq!(cmp_unverified["first_divergent_step"]["step_index"], 4);
    }
}
