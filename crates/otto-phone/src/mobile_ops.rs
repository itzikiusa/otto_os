//! Pass 5 mobile & remote-access reliability helpers (OT-36.04 .. OT-36.25).
//!
//! Pure, dependency-light domain logic + bounded in-memory stores for:
//! - OT-36.04: Machine name binding beside sensitive mobile actions
//! - OT-36.05: Distinguishing asleep vs unreachable paired Macs
//! - OT-36.06: Guided Tailscale hostname-change verified re-pairing
//! - OT-36.07: Owner-supplied phone names during pairing approval
//! - OT-36.08: Last verified connection ledger per paired device
//! - OT-36.09: Active-session / handoff impact preview before device revoke
//! - OT-36.10: Low-data terminal scrollback trimming
//! - OT-36.14: Compact change excerpts inside mobile approvals
//! - OT-36.18: Open desktop-only investigations on the paired Mac at the same location
//! - OT-36.19: Pending upload registry & offset-safe resume after network switch
//! - OT-36.21: Mobile notification preview prompt-redaction policy
//! - OT-36.23: Staged QR pairing failure diagnostics
//! - OT-36.24: Invitation expiry forecast before remote setup finishes
//! - OT-36.25: Per-saved-computer isolated remote diagnostics

use std::collections::HashMap;
use std::sync::{Mutex as StdMutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use otto_core::{Error, Id};
use serde::{Deserialize, Serialize};

use crate::budget::trim_utf8_bytes;
use crate::handoff::HandoffStore;
use crate::identity::{normalize_origin, MachineIdentity};
use crate::tailscale::PeerPresence;

/// Low-data terminal scrollback line limit (OT-36.10).
pub const LOW_DATA_SCROLLBACK_LINES: usize = 120;
/// Low-data terminal scrollback UTF-8 byte cap (16 KiB).
pub const LOW_DATA_SCROLLBACK_BYTES: usize = 16_384;
/// Standard terminal scrollback line limit.
pub const STANDARD_SCROLLBACK_LINES: usize = 5_000;
/// Default compact change excerpt byte cap (4 KiB, OT-36.14).
pub const DEFAULT_EXCERPT_MAX_BYTES: usize = 4_096;
/// Default compact change excerpt line cap.
pub const DEFAULT_EXCERPT_MAX_LINES: usize = 24;
/// Upper bound for in-memory tracking maps.
const MAX_STORE_ENTRIES: usize = 256;
/// Per-upload raw byte cap (16 MiB) for resumable mobile uploads (OT-36.19).
pub const MAX_UPLOAD_TOTAL_BYTES: u64 = 16 * 1024 * 1024;
/// Aggregate retained upload byte cap across the process (32 MiB).
const MAX_STORE_UPLOAD_BYTES: usize = 32 * 1024 * 1024;

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Pure-Rust RFC 3339 UTC/offset timestamp parser returning Unix epoch seconds
/// (used for per-device recency without extra crate dependencies, OT-36.09).
pub fn parse_rfc3339_epoch_secs(raw: &str) -> Option<u64> {
    let s = raw.trim();
    if s.len() < 20 {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
        || !matches!(bytes.get(10), Some(b'T' | b't' | b' '))
        || bytes.get(13) != Some(&b':')
        || bytes.get(16) != Some(&b':')
    {
        return None;
    }
    let year: i64 = s[0..4].parse().ok()?;
    let month: u32 = s[5..7].parse().ok()?;
    let day: u32 = s[8..10].parse().ok()?;
    let hour: i64 = s[11..13].parse().ok()?;
    let min: i64 = s[14..16].parse().ok()?;
    let sec: i64 = s[17..19].parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&min)
        || !(0..=60).contains(&sec)
    {
        return None;
    }
    let rest = &s[19..];
    let tz_start = rest.find(['Z', 'z', '+', '-']).unwrap_or(rest.len());
    let tz = &rest[tz_start..];
    let offset_secs: i64 = if tz.is_empty() || tz.eq_ignore_ascii_case("z") {
        0
    } else if tz.len() >= 6 && (tz.starts_with('+') || tz.starts_with('-')) {
        let sign = if tz.starts_with('-') { -1 } else { 1 };
        let oh: i64 = tz[1..3].parse().ok()?;
        let om: i64 = tz[4..6].parse().ok()?;
        sign * (oh * 3600 + om * 60)
    } else {
        return None;
    };

    // Howard Hinnant's days-from-civil algorithm (days since 1970-01-01).
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let total = days * 86_400 + hour * 3600 + min * 60 + sec - offset_secs;
    u64::try_from(total).ok()
}

/// Evaluate whether ONE specific device (by its own `last_seen_at` and verified
/// connection epoch) was active within `window_secs` (OT-36.09).
pub fn is_device_recently_active(
    last_seen_at: &str,
    verified_at_epoch: Option<u64>,
    window_secs: u64,
) -> bool {
    let now = now_epoch_secs();
    let cutoff = now.saturating_sub(window_secs);
    let seen_recent = parse_rfc3339_epoch_secs(last_seen_at).is_some_and(|ts| ts >= cutoff);
    let verified_recent = verified_at_epoch.is_some_and(|ts| ts >= cutoff);
    seen_recent || verified_recent
}

/// Decode standard RFC 4648 base64 (ignoring ASCII whitespace) with zero extra deps.
pub fn decode_base64(raw: &str) -> Result<Vec<u8>, Error> {
    let mut vals: Vec<u8> = Vec::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => 64,
            _ => {
                return Err(Error::Invalid(
                    "upload chunk data_b64 is not valid base64".into(),
                ))
            }
        };
        vals.push(v);
    }
    let (groups, remainder) = vals.as_chunks::<4>();
    if !remainder.is_empty() {
        return Err(Error::Invalid(
            "upload chunk data_b64 has invalid padding".into(),
        ));
    }
    let mut out = Vec::with_capacity(groups.len() * 3);
    for (idx, chunk) in groups.iter().enumerate() {
        let is_last = idx + 1 == groups.len();
        if chunk[0] == 64 || chunk[1] == 64 {
            return Err(Error::Invalid(
                "upload chunk data_b64 has invalid padding".into(),
            ));
        }
        if (chunk[2] == 64 || chunk[3] == 64) && !is_last {
            return Err(Error::Invalid(
                "upload chunk data_b64 has misplaced padding".into(),
            ));
        }
        out.push((chunk[0] << 2) | (chunk[1] >> 4));
        if chunk[2] != 64 {
            out.push((chunk[1] << 4) | (chunk[2] >> 2));
            if chunk[3] != 64 {
                out.push((chunk[2] << 6) | chunk[3]);
            }
        } else if chunk[3] != 64 {
            return Err(Error::Invalid(
                "upload chunk data_b64 has invalid padding".into(),
            ));
        }
    }
    Ok(out)
}

/// Pure-Rust FIPS 180-4 SHA-256 hex digest for completed upload verification (OT-36.19).
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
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
        for (&k, &wi) in K.iter().zip(w.iter()) {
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
// OT-36.05: Distinguish asleep vs unreachable paired Mac
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReachabilityKind {
    Online,
    LikelyAsleep,
    Unreachable,
    TailscaleOffline,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacReachability {
    pub kind: ReachabilityKind,
    pub distinguishable: bool,
    pub title: String,
    pub explanation: String,
    pub remediation: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub machine_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offline_for_secs: Option<u64>,
}

/// Classify whether a paired Mac appears asleep or unreachable when the tailnet
/// peer state is distinguishable (OT-36.05).
///
/// Heuristics:
/// - Tailscale not logged in / stopped → `TailscaleOffline` (distinguishable).
/// - Peer `online == true` → `Online` (distinguishable).
/// - Peer exists on tailnet, `online == false`, `in_network_map == true`, and
///   was seen recently (`<= 24h`) or carries a recent `last_seen_at` → `LikelyAsleep`.
/// - Peer missing from tailnet, not in network map, or offline > 24h with
///   network/DNS error → `Unreachable`.
pub fn classify_mac_reachability(
    tailscale_logged_in: bool,
    peer: Option<&PeerPresence>,
    offline_for_secs: Option<u64>,
    network_error: Option<&str>,
) -> MacReachability {
    if !tailscale_logged_in {
        return MacReachability {
            kind: ReachabilityKind::TailscaleOffline,
            distinguishable: true,
            title: "Tailscale is disconnected".into(),
            explanation: "Tailscale isn’t signed in or connected on this path, so Otto can’t reach the paired Mac."
                .into(),
            remediation: "Open Tailscale, sign in to the same tailnet, then retry.".into(),
            machine_name: peer.map(|p| p.name.clone()),
            last_seen_at: peer.and_then(|p| p.last_seen.clone()),
            offline_for_secs,
        };
    }

    let Some(p) = peer else {
        let trimmed_err = network_error.map(str::trim).filter(|e| !e.is_empty());
        if trimmed_err.is_none() {
            return MacReachability {
                kind: ReachabilityKind::Unknown,
                distinguishable: false,
                title: "Can’t confirm whether paired Mac is asleep or offline".into(),
                explanation: "No verified Tailscale peer observation is available right now, so Otto can’t tell if the Mac is asleep or your connection dropped.".into(),
                remediation: "Check your connection and Tailscale, then retry.".into(),
                machine_name: None,
                last_seen_at: None,
                offline_for_secs,
            };
        }
        let extra = format!(" ({})", trimmed_err.unwrap());
        return MacReachability {
            kind: ReachabilityKind::Unreachable,
            distinguishable: true,
            title: "Paired Mac is unreachable".into(),
            explanation: format!(
                "This Mac isn’t advertising on your tailnet right now{extra}. It may be powered off, off the network, or signed out of Tailscale."
            ),
            remediation: "Check that the Mac is powered on, connected to the internet, and signed in to Tailscale."
                .into(),
            machine_name: None,
            last_seen_at: None,
            offline_for_secs,
        };
    };

    if p.online {
        return MacReachability {
            kind: ReachabilityKind::Online,
            distinguishable: true,
            title: format!("{} is online", p.name),
            explanation: "The paired Mac is online and reachable over your private tailnet.".into(),
            remediation: "No action needed.".into(),
            machine_name: Some(p.name.clone()),
            last_seen_at: p.last_seen.clone(),
            offline_for_secs: Some(0),
        };
    }

    // Peer is known in the tailnet map and offline.
    // A Mac that closed its lid / went to sleep drops `Online` while remaining in
    // the tailnet map with a recent `LastSeen` (within 24 hours) and no hard DNS error.
    let recent_sleep_window = offline_for_secs.is_some_and(|s| s <= 86_400);
    let has_dns_or_route_error = network_error.is_some_and(|e| {
        let low = e.to_ascii_lowercase();
        low.contains("dns") || low.contains("refused") || low.contains("certificate")
    });

    if p.in_network_map && !has_dns_or_route_error && (recent_sleep_window || p.last_seen.is_some())
    {
        return MacReachability {
            kind: ReachabilityKind::LikelyAsleep,
            distinguishable: true,
            title: format!("{} appears to be asleep", p.name),
            explanation: format!(
                "{} is still registered on your tailnet but went idle/offline recently — consistent with macOS sleep or lid closed.",
                p.name
            ),
            remediation:
                "Wake the Mac (or enable Keep Awake in Otto Settings on that Mac) and pending actions will stay safely paused until you confirm."
                    .into(),
            machine_name: Some(p.name.clone()),
            last_seen_at: p.last_seen.clone(),
            offline_for_secs,
        };
    }

    MacReachability {
        kind: ReachabilityKind::Unreachable,
        distinguishable: true,
        title: format!("{} is unreachable", p.name),
        explanation: format!(
            "{} is offline on the tailnet{} — this looks like a network, daemon, or Tailscale outage rather than brief sleep.",
            p.name,
            network_error
                .filter(|e| !e.trim().is_empty())
                .map(|e| format!(" ({})", e.trim()))
                .unwrap_or_default()
        ),
        remediation:
            "Verify Tailscale and Otto are running on the Mac, or check for a hostname change."
                .into(),
        machine_name: Some(p.name.clone()),
        last_seen_at: p.last_seen.clone(),
        offline_for_secs,
    }
}

// ---------------------------------------------------------------------------
// OT-36.06: Guide a Tailscale hostname change through verified re-pairing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostnameChangeStep {
    pub step: u8,
    pub title: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostnameChangeGuide {
    pub changed: bool,
    pub previous_origin: String,
    pub current_origin: String,
    pub previous_host: String,
    pub current_host: String,
    pub requires_repairing: bool,
    pub summary: String,
    pub steps: Vec<HostnameChangeStep>,
}

fn extract_host(origin: &str) -> String {
    let trimmed = origin.trim();
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    without_scheme
        .split(['/', ':'])
        .next()
        .unwrap_or("")
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

/// Detect whether a Mac's Tailscale MagicDNS hostname changed and produce a
/// guided verified re-pairing checklist (OT-36.06).
pub fn detect_hostname_change(
    previous_origin: &str,
    current: &MachineIdentity,
) -> HostnameChangeGuide {
    let prev_norm = normalize_origin(previous_origin).unwrap_or_else(|| previous_origin.into());
    let curr_norm = normalize_origin(&current.origin).unwrap_or_else(|| current.origin.clone());
    let prev_host = extract_host(&prev_norm);
    let curr_host = extract_host(&curr_norm);
    let changed = !prev_host.is_empty() && !curr_host.is_empty() && prev_host != curr_host;

    if !changed {
        return HostnameChangeGuide {
            changed: false,
            previous_origin: prev_norm,
            current_origin: curr_norm,
            previous_host: prev_host,
            current_host: curr_host,
            requires_repairing: false,
            summary: "Tailscale hostname matches the verified origin.".into(),
            steps: Vec::new(),
        };
    }

    let machine_name = current.display_name();
    HostnameChangeGuide {
        changed: true,
        previous_origin: prev_norm,
        current_origin: curr_norm.clone(),
        previous_host: prev_host.clone(),
        current_host: curr_host.clone(),
        requires_repairing: true,
        summary: format!(
            "{machine_name} changed Tailscale hostname from {prev_host} to {curr_host}. Pending commands stay bound to the previous identity until verified re-pairing completes."
        ),
        steps: vec![
            HostnameChangeStep {
                step: 1,
                title: "Confirm the new hostname on your Mac".into(),
                detail: format!(
                    "In Settings → Phone access on {machine_name}, confirm Tailscale now serves {curr_norm}."
                ),
            },
            HostnameChangeStep {
                step: 2,
                title: "Scan a fresh pairing QR and match the 6-digit code".into(),
                detail: "Create a new pairing code on the Mac and approve it after checking both screens match.".into(),
            },
            HostnameChangeStep {
                step: 3,
                title: "Revoke the stale bookmark or previous device entry".into(),
                detail: format!(
                    "Remove {prev_host} from saved computers or revoke superseded phone entries so no action targets the old address."
                ),
            },
        ],
    }
}

// ---------------------------------------------------------------------------
// OT-36.08: Last verified connection per paired device
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifiedConnectionRecord {
    pub device_id: Id,
    pub verified_at_epoch: u64,
    pub peer_ip: Option<String>,
    pub transport: String,
    pub machine_id: String,
    pub machine_name: String,
    pub origin: String,
}

// ---------------------------------------------------------------------------
// OT-36.09: Preview active sessions affected by revoking a device
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AffectedSessionPreview {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub workspace_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevokeImpactPreview {
    pub device_id: Id,
    pub device_name: String,
    pub recently_active: bool,
    pub active_sessions: Vec<AffectedSessionPreview>,
    pub pending_handoffs: Vec<AffectedSessionPreview>,
    pub total_affected: usize,
    pub summary: String,
}

// ---------------------------------------------------------------------------
// OT-36.10: Low-data terminal scrollback trimming
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ScrollbackMode {
    #[default]
    LowData,
    Standard,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrimmedScrollback {
    pub mode: ScrollbackMode,
    pub lines: Vec<String>,
    pub total_lines: usize,
    pub omitted_lines: usize,
    pub transferred_bytes: usize,
    pub full_bytes: usize,
    pub saved_bytes: usize,
    pub can_load_older: bool,
}

/// Trim terminal scrollback lines for low-data mobile viewing, keeping the
/// most recent tail lines within line and UTF-8 byte caps (OT-36.10).
pub fn trim_scrollback(
    lines: &[String],
    mode: ScrollbackMode,
    max_lines_override: Option<usize>,
    max_bytes_override: Option<usize>,
) -> TrimmedScrollback {
    let total_lines = lines.len();
    let full_bytes: usize = lines.iter().map(|l| l.len() + 1).sum();
    let line_cap = max_lines_override.unwrap_or(match mode {
        ScrollbackMode::LowData => LOW_DATA_SCROLLBACK_LINES,
        ScrollbackMode::Standard => STANDARD_SCROLLBACK_LINES,
    });
    let byte_cap = max_bytes_override.unwrap_or(match mode {
        ScrollbackMode::LowData => LOW_DATA_SCROLLBACK_BYTES,
        ScrollbackMode::Standard => 2_000_000,
    });

    let mut kept_rev: Vec<String> = Vec::new();
    let mut used_bytes: usize = 0;

    for line in lines.iter().rev() {
        if kept_rev.len() >= line_cap {
            break;
        }
        let needed = line.len() + 1;
        if used_bytes + needed > byte_cap {
            if kept_rev.is_empty() && byte_cap > 0 {
                let (trimmed, _) = trim_utf8_bytes(line, byte_cap.saturating_sub(1));
                used_bytes = trimmed.len() + 1;
                kept_rev.push(trimmed);
            }
            break;
        }
        used_bytes += needed;
        kept_rev.push(line.clone());
    }
    kept_rev.reverse();
    let omitted_lines = total_lines.saturating_sub(kept_rev.len());
    let saved_bytes = full_bytes.saturating_sub(used_bytes);
    TrimmedScrollback {
        mode,
        lines: kept_rev,
        total_lines,
        omitted_lines,
        transferred_bytes: used_bytes,
        full_bytes,
        saved_bytes,
        can_load_older: omitted_lines > 0 || saved_bytes > 0,
    }
}

// ---------------------------------------------------------------------------
// OT-36.14: Compact change excerpt inside mobile approvals
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeFileSummary {
    pub path: String,
    pub additions: usize,
    pub deletions: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalChangeExcerpt {
    pub files: Vec<ChangeFileSummary>,
    pub total_additions: usize,
    pub total_deletions: usize,
    pub excerpt: String,
    pub shown_lines: usize,
    pub omitted_lines: usize,
    pub byte_len: usize,
    pub full_bytes: usize,
    pub truncated: bool,
}

/// Build a bounded, scannable change excerpt from a unified diff for mobile
/// approvals (OT-36.14). Never splits UTF-8 code points.
pub fn build_compact_change_excerpt(
    diff: &str,
    max_bytes: Option<usize>,
    max_lines: Option<usize>,
) -> ApprovalChangeExcerpt {
    let byte_cap = max_bytes
        .unwrap_or(DEFAULT_EXCERPT_MAX_BYTES)
        .clamp(256, 32_768);
    let line_cap = max_lines.unwrap_or(DEFAULT_EXCERPT_MAX_LINES).clamp(4, 200);
    let full_bytes = diff.len();

    let mut files: Vec<ChangeFileSummary> = Vec::new();
    let mut current_file: Option<ChangeFileSummary> = None;
    let mut total_additions = 0usize;
    let mut total_deletions = 0usize;
    let mut excerpt_lines: Vec<String> = Vec::new();
    let mut total_content_lines = 0usize;
    let mut used_bytes = 0usize;
    let mut truncated = false;

    for line in diff.lines() {
        if let Some(rest) = line.strip_prefix("+++ b/") {
            let next_path = rest.trim();
            if current_file.as_ref().map(|f| f.path.as_str()) != Some(next_path) {
                if let Some(prev) = current_file.take() {
                    files.push(prev);
                }
                current_file = Some(ChangeFileSummary {
                    path: next_path.to_string(),
                    additions: 0,
                    deletions: 0,
                });
            }
        } else if let Some(rest) = line.strip_prefix("diff --git a/") {
            if let Some((_, b)) = rest.split_once(" b/") {
                if let Some(prev) = current_file.take() {
                    files.push(prev);
                }
                current_file = Some(ChangeFileSummary {
                    path: b.trim().to_string(),
                    additions: 0,
                    deletions: 0,
                });
            }
        } else if line.starts_with('+') && !line.starts_with("+++") {
            total_additions += 1;
            if let Some(f) = current_file.as_mut() {
                f.additions += 1;
            }
        } else if line.starts_with('-') && !line.starts_with("---") {
            total_deletions += 1;
            if let Some(f) = current_file.as_mut() {
                f.deletions += 1;
            }
        }

        total_content_lines += 1;
        if excerpt_lines.len() < line_cap {
            let sep = usize::from(!excerpt_lines.is_empty());
            if used_bytes + sep + line.len() <= byte_cap {
                used_bytes += sep + line.len();
                excerpt_lines.push(line.to_string());
            } else {
                let rem = byte_cap.saturating_sub(used_bytes + sep);
                if rem >= 16 {
                    let (part, _) = trim_utf8_bytes(line, rem);
                    used_bytes += sep + part.len();
                    excerpt_lines.push(part);
                }
                truncated = true;
            }
        } else {
            truncated = true;
        }
    }
    if let Some(last) = current_file {
        files.push(last);
    }

    let excerpt = excerpt_lines.join("\n");
    let shown_lines = excerpt_lines.len();
    let omitted_lines = total_content_lines.saturating_sub(shown_lines);
    let byte_len = excerpt.len();
    if omitted_lines > 0 || byte_len < full_bytes {
        truncated = true;
    }

    ApprovalChangeExcerpt {
        files,
        total_additions,
        total_deletions,
        excerpt,
        shown_lines,
        omitted_lines,
        byte_len,
        full_bytes,
        truncated,
    }
}

// ---------------------------------------------------------------------------
// OT-36.18: Open desktop-only investigations on the paired Mac at same location
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopOpenRequest {
    pub machine_id: String,
    pub workspace_id: String,
    pub route: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<String>,
    pub idempotency_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopOpenReceipt {
    pub request_id: String,
    pub idempotent_replay: bool,
    pub machine_id: String,
    pub workspace_id: String,
    pub route: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anchor: Option<String>,
    pub desktop_url: String,
    pub queued_at_epoch: u64,
    #[serde(default)]
    pub consumed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consumed_at_epoch: Option<u64>,
}

// ---------------------------------------------------------------------------
// OT-36.19: Pending uploads & resume progress after network switch
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UploadStatus {
    Pending,
    Uploading,
    PausedNetworkSwitch,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingUpload {
    pub upload_id: String,
    pub owner_id: Id,
    pub machine_id: String,
    pub file_name: String,
    pub total_bytes: u64,
    pub uploaded_bytes: u64,
    #[serde(default)]
    pub stored_bytes: u64,
    pub chunk_size: u64,
    pub status: UploadStatus,
    pub network_switches: u32,
    pub last_acked_chunk: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    pub updated_at_epoch: u64,
}

// ---------------------------------------------------------------------------
// OT-36.21: Hide prompt text from mobile notification previews
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationPreviewPolicy {
    pub hide_prompt_text: bool,
    pub show_machine_name: bool,
}

impl Default for NotificationPreviewPolicy {
    fn default() -> Self {
        Self {
            hide_prompt_text: false,
            show_machine_name: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormattedNotificationPreview {
    pub title: String,
    pub body: String,
    pub redacted: bool,
}

/// Format a mobile notification preview respecting `hide_prompt_text` (OT-36.21).
pub fn format_mobile_notification_preview(
    machine_name: &str,
    action_title: &str,
    prompt_text: &str,
    policy: &NotificationPreviewPolicy,
) -> FormattedNotificationPreview {
    let title = if policy.show_machine_name && !machine_name.trim().is_empty() {
        format!("{} · {}", machine_name.trim(), action_title.trim())
    } else {
        action_title.trim().to_string()
    };
    if policy.hide_prompt_text {
        return FormattedNotificationPreview {
            title,
            body: "Prompt hidden on lock screen — open Otto to review.".into(),
            redacted: true,
        };
    }
    let (body, _) = trim_utf8_bytes(prompt_text.trim(), 160);
    FormattedNotificationPreview {
        title,
        body,
        redacted: false,
    }
}

// ---------------------------------------------------------------------------
// OT-36.23: Resolve failed QR pairing by identifying the failing stage
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PairingStage {
    TailnetReachability,
    CodeFormat,
    ClaimCode,
    MacApproval,
    TokenCollection,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingFailureDiagnosis {
    pub stage: PairingStage,
    pub stage_number: u8,
    pub stage_label: String,
    pub cause: String,
    pub recovery: String,
    pub preserves_pending_state: bool,
}

/// Identify the exact failing QR pairing stage and concrete recovery path (OT-36.23).
pub fn diagnose_pairing_failure(
    http_status: Option<u16>,
    phase: &str,
    code_valid: bool,
    has_poll_secret: bool,
    detail: Option<&str>,
) -> PairingFailureDiagnosis {
    if !code_valid && !has_poll_secret {
        return PairingFailureDiagnosis {
            stage: PairingStage::CodeFormat,
            stage_number: 1,
            stage_label: "QR code validation".into(),
            cause: "The pairing link is incomplete or corrupted.".into(),
            recovery: "Scan a fresh QR code from Settings → Phone access → Pair phone on your Mac."
                .into(),
            preserves_pending_state: false,
        };
    }
    if http_status == Some(403) || phase == "not-tailnet" {
        return PairingFailureDiagnosis {
            stage: PairingStage::TailnetReachability,
            stage_number: 1,
            stage_label: "Tailnet reachability".into(),
            cause: "This phone didn’t arrive over your private Tailscale network.".into(),
            recovery:
                "Open Tailscale on this phone, connect to the same tailnet as your Mac, then tap Try again."
                    .into(),
            preserves_pending_state: true,
        };
    }
    if phase == "denied" {
        return PairingFailureDiagnosis {
            stage: PairingStage::MacApproval,
            stage_number: 3,
            stage_label: "Mac approval".into(),
            cause: "The pairing request was denied on the Mac.".into(),
            recovery: "Start a new pairing from Settings → Phone access on the Mac and approve it."
                .into(),
            preserves_pending_state: false,
        };
    }
    if phase == "claiming" || (!has_poll_secret && matches!(http_status, Some(404 | 409 | 410))) {
        return PairingFailureDiagnosis {
            stage: PairingStage::ClaimCode,
            stage_number: 2,
            stage_label: "Claim one-time code".into(),
            cause: detail
                .filter(|d| !d.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    "This one-time pairing code was already used or expired.".into()
                }),
            recovery: "Generate a fresh QR code on the Mac and scan it once.".into(),
            preserves_pending_state: false,
        };
    }
    if has_poll_secret && matches!(http_status, Some(404 | 410) | None) && phase == "expired" {
        return PairingFailureDiagnosis {
            stage: PairingStage::MacApproval,
            stage_number: 3,
            stage_label: "Mac approval".into(),
            cause: "The two-minute approval window expired before the Mac confirmed the code."
                .into(),
            recovery: "Create a new pairing code on your Mac and approve within 2 minutes.".into(),
            preserves_pending_state: false,
        };
    }
    if has_poll_secret {
        return PairingFailureDiagnosis {
            stage: PairingStage::TokenCollection,
            stage_number: 4,
            stage_label: "Collect device token".into(),
            cause: detail
                .filter(|d| !d.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    "Connection dropped while waiting to collect the approved device token.".into()
                }),
            recovery:
                "Keep this page open and tap Reconnect now — your poll handle is preserved so approval won’t be repeated."
                    .into(),
            preserves_pending_state: true,
        };
    }
    PairingFailureDiagnosis {
        stage: PairingStage::ClaimCode,
        stage_number: 2,
        stage_label: "Claim one-time code".into(),
        cause: detail
            .filter(|d| !d.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| "Couldn’t reach your Mac to claim the pairing code.".into()),
        recovery: "Check that your Mac is awake on Tailscale, then tap Try again.".into(),
        preserves_pending_state: true,
    }
}

// ---------------------------------------------------------------------------
// OT-36.24: Warn when an invitation may expire before remote setup finishes
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvitationExpiryForecast {
    pub remaining_secs: u64,
    pub estimated_setup_secs: u64,
    pub at_risk: bool,
    pub expired: bool,
    pub severity: String,
    pub warning: Option<String>,
}

/// Evaluate whether an invitation or pairing code may expire before setup finishes (OT-36.24).
pub fn evaluate_invitation_expiry(
    remaining_secs: u64,
    estimated_setup_secs: u64,
) -> InvitationExpiryForecast {
    let setup = estimated_setup_secs.max(15);
    let buffer = 15u64;
    if remaining_secs == 0 {
        return InvitationExpiryForecast {
            remaining_secs: 0,
            estimated_setup_secs: setup,
            at_risk: true,
            expired: true,
            severity: "expired".into(),
            warning: Some(
                "This invitation has already expired. Create a fresh invitation before continuing."
                    .into(),
            ),
        };
    }
    let at_risk = remaining_secs < setup.saturating_add(buffer);
    let severity = if remaining_secs < setup / 2 {
        "high"
    } else if at_risk {
        "warn"
    } else {
        "ok"
    };
    let warning = at_risk.then(|| {
        format!(
            "Expires in {remaining_secs}s — remote setup usually takes about {setup}s. Create a fresh code before starting so setup doesn’t fail mid-way."
        )
    });
    InvitationExpiryForecast {
        remaining_secs,
        estimated_setup_secs: setup,
        at_risk,
        expired: false,
        severity: severity.into(),
        warning,
    }
}

// ---------------------------------------------------------------------------
// OT-36.25: Per-saved-computer isolated remote diagnostics
// ---------------------------------------------------------------------------

/// Client observations only. The authenticated owner and check time come from the server.
#[derive(Deserialize)]
pub struct RecordDiagnosticReq {
    pub origin: String,
    #[serde(default)]
    pub machine_id: Option<String>,
    pub status: String,
    #[serde(default)]
    pub latency_ms: Option<u32>,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub reconnect_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComputerDiagnosticRecord {
    pub origin: String,
    pub machine_id: Option<String>,
    pub status: String,
    pub latency_ms: Option<u32>,
    pub last_error: Option<String>,
    pub reconnect_count: u32,
    pub checked_at_epoch: u64,
}

// ---------------------------------------------------------------------------
// Bounded in-memory process store for Pass 5 mobile operations
// ---------------------------------------------------------------------------

#[derive(Default)]
struct MobileOpsInner {
    /// OT-36.07: pairing_id -> (owner_user_id, custom_name, reservation_token)
    approval_names: HashMap<Id, (Id, String, u64)>,
    next_approval_token: u64,
    /// OT-36.08: device_id -> last verified connection
    verified_connections: HashMap<Id, VerifiedConnectionRecord>,
    /// OT-36.18: (owner_id, idempotency_key) -> DesktopOpenReceipt
    desktop_opens: HashMap<(Id, String), DesktopOpenReceipt>,
    /// OT-36.19: upload_id -> PendingUpload
    uploads: HashMap<String, PendingUpload>,
    /// OT-36.19: upload_id -> actual received file bytes
    upload_bytes: HashMap<String, Vec<u8>>,
    /// OT-36.21: owner_id -> NotificationPreviewPolicy
    notification_policies: HashMap<Id, NotificationPreviewPolicy>,
    /// OT-36.25: (owner_id, canonical_origin) -> ComputerDiagnosticRecord
    computer_diagnostics: HashMap<(Id, String), ComputerDiagnosticRecord>,
}

pub struct MobileOpsStore {
    inner: StdMutex<MobileOpsInner>,
}

impl MobileOpsStore {
    pub fn new() -> Self {
        Self {
            inner: StdMutex::new(MobileOpsInner::default()),
        }
    }

    pub fn global() -> &'static Self {
        static STORE: OnceLock<MobileOpsStore> = OnceLock::new();
        STORE.get_or_init(MobileOpsStore::new)
    }

    // ---- OT-36.07 ---------------------------------------------------------

    /// Reserve an owner-supplied name for `pairing_id` only if no reservation
    /// already exists. Returns `Some(token)` when this call created the entry,
    /// or `None` when a prior approval already holds a reservation (so a retry
    /// after a lost response can never overwrite or roll back the committed
    /// approval's name before the phone polls).
    pub fn reserve_approved_name(&self, pairing_id: Id, owner_id: Id, name: String) -> Option<u64> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.approval_names.contains_key(&pairing_id) {
            return None;
        }
        if g.approval_names.len() >= MAX_STORE_ENTRIES {
            g.approval_names.clear();
        }
        g.next_approval_token = g.next_approval_token.saturating_add(1);
        let tok = g.next_approval_token;
        g.approval_names.insert(pairing_id, (owner_id, name, tok));
        Some(tok)
    }

    /// Roll back a reservation ONLY if `token` still owns the entry.
    pub fn rollback_approved_name(&self, pairing_id: &Id, token: u64) -> bool {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.approval_names
            .get(pairing_id)
            .is_some_and(|(_, _, tok)| *tok == token)
        {
            g.approval_names.remove(pairing_id);
            true
        } else {
            false
        }
    }

    pub fn set_approved_name(&self, pairing_id: Id, owner_id: Id, name: String) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.approval_names.len() >= MAX_STORE_ENTRIES {
            g.approval_names.clear();
        }
        g.next_approval_token = g.next_approval_token.saturating_add(1);
        let tok = g.next_approval_token;
        g.approval_names.insert(pairing_id, (owner_id, name, tok));
    }

    pub fn take_approved_name(&self, pairing_id: &Id) -> Option<(Id, String)> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.approval_names
            .remove(pairing_id)
            .map(|(owner, name, _)| (owner, name))
    }

    // ---- OT-36.08 ---------------------------------------------------------

    pub fn record_verified_connection(
        &self,
        device_id: Id,
        peer_ip: Option<String>,
        transport: impl Into<String>,
        identity: &MachineIdentity,
    ) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.verified_connections.len() >= MAX_STORE_ENTRIES
            && !g.verified_connections.contains_key(&device_id)
        {
            g.verified_connections.clear();
        }
        g.verified_connections.insert(
            device_id.clone(),
            VerifiedConnectionRecord {
                device_id,
                verified_at_epoch: now_epoch_secs(),
                peer_ip,
                transport: transport.into(),
                machine_id: identity.machine_id.clone(),
                machine_name: identity.display_name(),
                origin: identity.origin.clone(),
            },
        );
    }

    pub fn verified_connections_for(
        &self,
        device_ids: &[Id],
    ) -> HashMap<Id, VerifiedConnectionRecord> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        device_ids
            .iter()
            .filter_map(|id| {
                g.verified_connections
                    .get(id)
                    .cloned()
                    .map(|r| (id.clone(), r))
            })
            .collect()
    }

    // ---- OT-36.09 ---------------------------------------------------------

    pub fn build_revoke_preview(
        &self,
        owner_id: &Id,
        device_id: &Id,
        device_name: &str,
        recently_active: bool,
        host_sessions: Vec<AffectedSessionPreview>,
    ) -> RevokeImpactPreview {
        let handoffs = HandoffStore::global().list_for_owner(owner_id);
        // Require a verified association to THIS specific device_id; keep
        // `recently_active` strictly separate so other devices' or unassigned
        // handoffs are never misattributed to this device (OT-36.09).
        let pending_handoffs: Vec<AffectedSessionPreview> = handoffs
            .into_iter()
            .filter(|h| h.accepted_answer.is_none())
            .filter(|h| {
                h.phone_draft
                    .as_ref()
                    .and_then(|d| d.device_id.as_ref())
                    .is_some_and(|did| did == device_id)
            })
            .map(|h| AffectedSessionPreview {
                id: h.handoff_id,
                kind: h.binding.entity_kind.as_str().into(),
                title: h
                    .prompt_summary
                    .unwrap_or_else(|| format!("{} ({})", h.route, h.binding.revision)),
                workspace_id: Some(h.binding.workspace_id),
            })
            .collect();

        let total_affected = host_sessions.len() + pending_handoffs.len();
        let summary = if total_affected == 0 {
            if recently_active {
                format!(
                    "Revoking “{device_name}” signs it out immediately. It was active recently, though no specific sessions or pending handoffs are currently attributed to it."
                )
            } else {
                format!(
                    "Revoking “{device_name}” signs it out immediately. No active sessions or pending mobile handoffs are attached right now."
                )
            }
        } else {
            format!(
                "Revoking “{device_name}” signs it out immediately and disconnects {} active item{}.",
                total_affected,
                if total_affected == 1 { "" } else { "s" }
            )
        };

        RevokeImpactPreview {
            device_id: device_id.clone(),
            device_name: device_name.to_string(),
            recently_active,
            active_sessions: host_sessions,
            pending_handoffs,
            total_affected,
            summary,
        }
    }

    // ---- OT-36.18 ---------------------------------------------------------

    pub fn queue_desktop_open(
        &self,
        owner_id: &Id,
        req: DesktopOpenRequest,
        origin: &str,
    ) -> Result<DesktopOpenReceipt, Error> {
        let route = req
            .route
            .trim()
            .trim_start_matches('#')
            .trim_start_matches('/');
        if route.is_empty() || route.len() > 256 || route.contains("..") {
            return Err(Error::Invalid("route must be a safe in-app route".into()));
        }
        let idem = req.idempotency_key.trim();
        if idem.is_empty() || idem.len() > 128 {
            return Err(Error::Invalid("idempotency_key is required".into()));
        }
        let key = (owner_id.clone(), idem.to_string());
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = g.desktop_opens.get(&key) {
            let mut replay = existing.clone();
            replay.idempotent_replay = true;
            return Ok(replay);
        }
        if g.desktop_opens.len() >= MAX_STORE_ENTRIES {
            g.desktop_opens.clear();
        }
        let mut desktop_url = format!("{}/#/{}", origin.trim_end_matches('/'), route);
        let mut params: Vec<String> = vec![format!("ws={}", req.workspace_id.trim())];
        if let Some(fp) = req
            .file_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            params.push(format!("file={fp}"));
        }
        if let Some(line) = req.line {
            params.push(format!("line={line}"));
        }
        if let Some(anchor) = req
            .anchor
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            params.push(format!("anchor={anchor}"));
        }
        desktop_url.push('?');
        desktop_url.push_str(&params.join("&"));

        let receipt = DesktopOpenReceipt {
            request_id: otto_core::new_id().to_string(),
            idempotent_replay: false,
            machine_id: req.machine_id,
            workspace_id: req.workspace_id,
            route: route.to_string(),
            file_path: req.file_path,
            line: req.line,
            anchor: req.anchor,
            desktop_url,
            queued_at_epoch: now_epoch_secs(),
            consumed: false,
            consumed_at_epoch: None,
        };
        g.desktop_opens.insert(key, receipt.clone());
        Ok(receipt)
    }

    pub fn list_desktop_opens(&self, owner_id: &Id) -> Vec<DesktopOpenReceipt> {
        self.list_desktop_opens_filtered(owner_id, false)
    }

    pub fn list_desktop_opens_filtered(
        &self,
        owner_id: &Id,
        pending_only: bool,
    ) -> Vec<DesktopOpenReceipt> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<DesktopOpenReceipt> = g
            .desktop_opens
            .iter()
            .filter(|((uid, _), rec)| uid == owner_id && (!pending_only || !rec.consumed))
            .map(|(_, v)| v.clone())
            .collect();
        out.sort_by_key(|item| std::cmp::Reverse(item.queued_at_epoch));
        out
    }

    /// Mark a queued desktop open as consumed by the Mac UI so reconnects never
    /// open the same investigation twice (OT-36.18).
    pub fn ack_desktop_open(
        &self,
        owner_id: &Id,
        request_id: &str,
    ) -> Result<DesktopOpenReceipt, Error> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let rec = g
            .desktop_opens
            .iter_mut()
            .find(|((uid, _), v)| uid == owner_id && v.request_id == request_id)
            .map(|(_, v)| v)
            .ok_or_else(|| Error::NotFound("desktop open request not found".into()))?;
        if !rec.consumed {
            rec.consumed = true;
            rec.consumed_at_epoch = Some(now_epoch_secs());
        }
        Ok(rec.clone())
    }

    // ---- OT-36.19 ---------------------------------------------------------

    pub fn create_upload(
        &self,
        owner_id: &Id,
        machine_id: String,
        file_name: String,
        total_bytes: u64,
        chunk_size: u64,
    ) -> Result<PendingUpload, Error> {
        let clean_name = file_name.trim();
        if clean_name.is_empty() || clean_name.len() > 256 || clean_name.contains("..") {
            return Err(Error::Invalid("invalid upload file_name".into()));
        }
        if total_bytes == 0 {
            return Err(Error::Invalid("total_bytes must be > 0".into()));
        }
        if total_bytes > MAX_UPLOAD_TOTAL_BYTES {
            return Err(Error::PayloadTooLarge(format!(
                "upload exceeds maximum {} byte limit",
                MAX_UPLOAD_TOTAL_BYTES
            )));
        }
        let upload_id = otto_core::new_id().to_string();
        let entry = PendingUpload {
            upload_id: upload_id.clone(),
            owner_id: owner_id.clone(),
            machine_id,
            file_name: clean_name.to_string(),
            total_bytes,
            uploaded_bytes: 0,
            stored_bytes: 0,
            chunk_size: chunk_size.clamp(4_096, 4_194_304),
            status: UploadStatus::Pending,
            network_switches: 0,
            last_acked_chunk: 0,
            sha256: None,
            updated_at_epoch: now_epoch_secs(),
        };
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let total_retained: usize = g.upload_bytes.values().map(Vec::len).sum();
        if g.uploads.len() >= MAX_STORE_ENTRIES || total_retained >= MAX_STORE_UPLOAD_BYTES {
            g.uploads.clear();
            g.upload_bytes.clear();
        }
        g.uploads.insert(upload_id.clone(), entry.clone());
        g.upload_bytes.insert(upload_id, Vec::new());
        Ok(entry)
    }

    pub fn ack_upload_chunk(
        &self,
        owner_id: &Id,
        upload_id: &str,
        offset: u64,
        chunk_data: &[u8],
    ) -> Result<PendingUpload, Error> {
        if chunk_data.is_empty() {
            return Err(Error::Invalid(
                "upload chunk must contain actual file bytes".into(),
            ));
        }
        let chunk_bytes = chunk_data.len() as u64;
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let up = g
            .uploads
            .get(upload_id)
            .filter(|u| u.owner_id == *owner_id)
            .ok_or_else(|| Error::NotFound("upload not found".into()))?;
        let total_bytes = up.total_bytes;
        let current_uploaded = up.uploaded_bytes;

        if offset.saturating_add(chunk_bytes) > total_bytes {
            return Err(Error::Invalid(format!(
                "chunk range {offset}..{} exceeds declared total_bytes {total_bytes}",
                offset.saturating_add(chunk_bytes)
            )));
        }
        // Idempotent replay of an already-stored chunk after a dropped ack / network switch.
        if offset.saturating_add(chunk_bytes) <= current_uploaded {
            let stored = g
                .upload_bytes
                .get(upload_id)
                .ok_or_else(|| Error::NotFound("upload buffer not found".into()))?;
            let start = offset as usize;
            let end = (offset + chunk_bytes) as usize;
            if stored.get(start..end) != Some(chunk_data) {
                return Err(Error::Conflict(
                    "replayed chunk bytes do not match previously stored bytes".into(),
                ));
            }
            return Ok(g.uploads.get(upload_id).unwrap().clone());
        }
        if offset != current_uploaded {
            return Err(Error::Conflict(format!(
                "resume offset mismatch: expected {current_uploaded}, got {offset}"
            )));
        }

        let buf = g.upload_bytes.entry(upload_id.to_string()).or_default();
        buf.extend_from_slice(chunk_data);
        let new_stored = buf.len() as u64;
        let digest = if new_stored >= total_bytes {
            Some(sha256_hex(buf))
        } else {
            None
        };

        let up = g.uploads.get_mut(upload_id).unwrap();
        up.uploaded_bytes = new_stored;
        up.stored_bytes = new_stored;
        up.last_acked_chunk += 1;
        if let Some(hex) = digest {
            up.sha256 = Some(hex);
            up.status = UploadStatus::Completed;
        } else {
            up.status = UploadStatus::Uploading;
        }
        up.updated_at_epoch = now_epoch_secs();
        Ok(up.clone())
    }

    pub fn get_upload_bytes(
        &self,
        owner_id: &Id,
        upload_id: &str,
    ) -> Result<(PendingUpload, Vec<u8>), Error> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let up = g
            .uploads
            .get(upload_id)
            .filter(|u| u.owner_id == *owner_id)
            .cloned()
            .ok_or_else(|| Error::NotFound("upload not found".into()))?;
        let bytes = g.upload_bytes.get(upload_id).cloned().unwrap_or_default();
        Ok((up, bytes))
    }

    pub fn resume_upload_after_network_switch(
        &self,
        owner_id: &Id,
        upload_id: &str,
        network_switched: bool,
    ) -> Result<PendingUpload, Error> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let up = g
            .uploads
            .get_mut(upload_id)
            .filter(|u| u.owner_id == *owner_id)
            .ok_or_else(|| Error::NotFound("upload not found".into()))?;
        if network_switched {
            up.network_switches += 1;
        }
        if up.status != UploadStatus::Completed {
            up.status = if network_switched {
                UploadStatus::PausedNetworkSwitch
            } else {
                UploadStatus::Uploading
            };
        }
        up.updated_at_epoch = now_epoch_secs();
        Ok(up.clone())
    }

    pub fn list_uploads(&self, owner_id: &Id) -> Vec<PendingUpload> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<PendingUpload> = g
            .uploads
            .values()
            .filter(|u| u.owner_id == *owner_id)
            .cloned()
            .collect();
        out.sort_by_key(|item| std::cmp::Reverse(item.updated_at_epoch));
        out
    }

    // ---- OT-36.21 ---------------------------------------------------------

    pub fn notification_policy(&self, owner_id: &Id) -> NotificationPreviewPolicy {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.notification_policies
            .get(owner_id)
            .cloned()
            .unwrap_or_default()
    }

    pub fn set_notification_policy(
        &self,
        owner_id: &Id,
        policy: NotificationPreviewPolicy,
    ) -> NotificationPreviewPolicy {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.notification_policies
            .insert(owner_id.clone(), policy.clone());
        policy
    }

    // ---- OT-36.25 ---------------------------------------------------------

    pub fn record_computer_diagnostic(
        &self,
        owner_id: &Id,
        req: RecordDiagnosticReq,
    ) -> Result<ComputerDiagnosticRecord, Error> {
        let RecordDiagnosticReq {
            origin,
            machine_id,
            status,
            latency_ms,
            last_error,
            reconnect_count,
        } = req;
        let origin = normalize_origin(&origin)
            .ok_or_else(|| Error::Invalid("origin must be a valid URL origin".into()))?;
        let rec = ComputerDiagnosticRecord {
            origin: origin.clone(),
            machine_id,
            status,
            latency_ms,
            last_error,
            reconnect_count,
            checked_at_epoch: now_epoch_secs(),
        };
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.computer_diagnostics.len() >= MAX_STORE_ENTRIES {
            g.computer_diagnostics.clear();
        }
        g.computer_diagnostics
            .insert((owner_id.clone(), origin), rec.clone());
        Ok(rec)
    }

    pub fn list_computer_diagnostics(&self, owner_id: &Id) -> Vec<ComputerDiagnosticRecord> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<ComputerDiagnosticRecord> = g
            .computer_diagnostics
            .iter()
            .filter(|((uid, _), _)| uid == owner_id)
            .map(|(_, v)| v.clone())
            .collect();
        out.sort_by(|a, b| a.origin.cmp(&b.origin));
        out
    }
}

impl Default for MobileOpsStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reachability_distinguishes_asleep_vs_unreachable() {
        let peer_asleep = PeerPresence {
            name: "studio-mac".into(),
            dns_name: "studio-mac.tail1.ts.net".into(),
            os: "macOS".into(),
            online: false,
            active: false,
            in_network_map: true,
            last_seen: Some("2026-12-20T17:40:00Z".into()),
        };
        let asleep = classify_mac_reachability(true, Some(&peer_asleep), Some(300), None);
        assert_eq!(asleep.kind, ReachabilityKind::LikelyAsleep);
        assert!(asleep.distinguishable);
        assert!(asleep.title.contains("asleep"));

        let unreachable = classify_mac_reachability(
            true,
            Some(&peer_asleep),
            Some(200_000),
            Some("DNS lookup failed"),
        );
        assert_eq!(unreachable.kind, ReachabilityKind::Unreachable);
        assert!(unreachable.title.contains("unreachable"));

        let ts_off = classify_mac_reachability(false, None, None, None);
        assert_eq!(ts_off.kind, ReachabilityKind::TailscaleOffline);
    }

    #[test]
    fn hostname_change_produces_verified_repairing_steps() {
        let current = MachineIdentity {
            machine_id: "ts:studio-new.tail1.ts.net:7700".into(),
            origin: "https://studio-new.tail1.ts.net".into(),
            fingerprint: None,
            label: Some("Studio Mac".into()),
        };
        let guide = detect_hostname_change("https://studio-old.tail1.ts.net", &current);
        assert!(guide.changed);
        assert!(guide.requires_repairing);
        assert_eq!(guide.previous_host, "studio-old.tail1.ts.net");
        assert_eq!(guide.current_host, "studio-new.tail1.ts.net");
        assert_eq!(guide.steps.len(), 3);
    }

    #[test]
    fn low_data_scrollback_trims_to_tail_within_byte_and_line_caps() {
        let lines: Vec<String> = (0..500)
            .map(|i| format!("line-{i:04}: build step output payload"))
            .collect();
        let trimmed = trim_scrollback(&lines, ScrollbackMode::LowData, None, None);
        assert!(trimmed.lines.len() <= LOW_DATA_SCROLLBACK_LINES);
        assert!(trimmed.transferred_bytes <= LOW_DATA_SCROLLBACK_BYTES);
        assert_eq!(trimmed.lines.last().unwrap(), lines.last().unwrap());
        assert!(trimmed.omitted_lines > 0);
        assert!(trimmed.can_load_older);
    }

    #[test]
    fn compact_change_excerpt_summarizes_files_and_bounds_diff() {
        let mut diff = String::from(
            "diff --git a/src/auth.rs b/src/auth.rs\n--- a/src/auth.rs\n+++ b/src/auth.rs\n@@ -1,2 +1,3 @@\n-old_call();\n+new_call();\n+audit();\n",
        );
        for i in 0..80 {
            diff.push_str(&format!("+extra line {i} in diff\n"));
        }
        let ex = build_compact_change_excerpt(&diff, Some(512), Some(12));
        assert_eq!(ex.files.len(), 1);
        assert_eq!(ex.files[0].path, "src/auth.rs");
        assert_eq!(ex.total_additions, 82);
        assert_eq!(ex.total_deletions, 1);
        assert!(ex.truncated);
        assert!(ex.byte_len <= 512);
        assert!(ex.shown_lines <= 12);
    }

    #[test]
    fn notification_policy_hides_prompt_text_while_keeping_machine_name() {
        let policy = NotificationPreviewPolicy {
            hide_prompt_text: true,
            show_machine_name: true,
        };
        let preview = format_mobile_notification_preview(
            "Studio Mac",
            "Approval needed",
            "DROP TABLE staging_orders;",
            &policy,
        );
        assert!(preview.redacted);
        assert!(preview.title.contains("Studio Mac"));
        assert!(!preview.body.contains("DROP TABLE"));
    }

    #[test]
    fn qr_pairing_diagnosis_identifies_each_failing_stage() {
        let tailnet = diagnose_pairing_failure(Some(403), "not-tailnet", true, false, None);
        assert_eq!(tailnet.stage, PairingStage::TailnetReachability);
        assert!(tailnet.preserves_pending_state);

        let claim = diagnose_pairing_failure(Some(404), "claiming", true, false, None);
        assert_eq!(claim.stage, PairingStage::ClaimCode);
        assert!(!claim.preserves_pending_state);

        let approval = diagnose_pairing_failure(None, "denied", true, true, None);
        assert_eq!(approval.stage, PairingStage::MacApproval);

        let collect = diagnose_pairing_failure(None, "waiting", true, true, Some("timeout"));
        assert_eq!(collect.stage, PairingStage::TokenCollection);
        assert!(collect.preserves_pending_state);
    }

    #[test]
    fn invitation_expiry_warns_when_remaining_below_setup_duration() {
        let warn = evaluate_invitation_expiry(45, 90);
        assert!(warn.at_risk);
        assert!(!warn.expired);
        assert!(warn.warning.is_some());

        let ok = evaluate_invitation_expiry(300, 90);
        assert!(!ok.at_risk);
        assert!(ok.warning.is_none());
    }

    #[test]
    fn uploads_resume_at_exact_offset_store_real_bytes_and_ignore_duplicate_chunks_after_network_switch(
    ) {
        let store = MobileOpsStore::new();
        let owner = Id::from("user-1");
        let original: Vec<u8> = (0..100_000usize)
            .map(|i| ((i * 31 + 7) % 251) as u8)
            .collect();
        let up = store
            .create_upload(
                &owner,
                "mac-a".into(),
                "screenshot.png".into(),
                original.len() as u64,
                32_768,
            )
            .unwrap();
        // Empty chunk is rejected — cannot advance without real content bytes.
        assert!(store
            .ack_upload_chunk(&owner, &up.upload_id, 0, &[])
            .is_err());

        let chunk0 = &original[..32_768];
        let chunk1 = &original[32_768..];
        let up = store
            .ack_upload_chunk(&owner, &up.upload_id, 0, chunk0)
            .unwrap();
        assert_eq!(up.uploaded_bytes, 32_768);
        assert_eq!(up.stored_bytes, 32_768);
        let paused = store
            .resume_upload_after_network_switch(&owner, &up.upload_id, true)
            .unwrap();
        assert_eq!(paused.status, UploadStatus::PausedNetworkSwitch);
        assert_eq!(paused.network_switches, 1);
        // Replaying chunk 0 after a dropped ack is idempotent and does not double-count.
        let replay = store
            .ack_upload_chunk(&owner, &up.upload_id, 0, chunk0)
            .unwrap();
        assert_eq!(replay.uploaded_bytes, 32_768);
        assert_eq!(replay.stored_bytes, 32_768);
        // Next chunk continues cleanly from 32_768 and verifies assembled file digest.
        let next = store
            .ack_upload_chunk(&owner, &up.upload_id, 32_768, chunk1)
            .unwrap();
        assert_eq!(next.status, UploadStatus::Completed);
        assert_eq!(next.uploaded_bytes, 100_000);
        assert_eq!(next.stored_bytes, 100_000);
        assert_eq!(next.sha256.as_deref(), Some(sha256_hex(&original).as_str()));
        let (_, assembled) = store.get_upload_bytes(&owner, &up.upload_id).unwrap();
        assert_eq!(assembled, original);
    }

    #[test]
    fn revoke_preview_does_not_attribute_other_devices_or_unassigned_handoffs_when_recently_active()
    {
        let store = MobileOpsStore::new();
        let owner = Id::from("user-revoke-iso");
        let dev_a = Id::from("dev-a");
        let dev_b = Id::from("dev-b");

        let binding_b = crate::handoff::HandoffBinding {
            machine_id: "mac-studio".into(),
            workspace_id: "ws-core".into(),
            entity_kind: crate::handoff::HandoffEntityKind::Thread,
            entity_id: "th-dev-b".into(),
            revision: "rev-1".into(),
        };
        let h_b = HandoffStore::global()
            .create(&owner, binding_b, Some("Device B question".into()), None)
            .unwrap();
        HandoffStore::global()
            .save_draft(
                &owner,
                &h_b.handoff_id,
                crate::handoff::HandoffSurface::Phone,
                "Draft from B".into(),
                "rev-1",
                Some(dev_b.to_string()),
            )
            .unwrap();

        let binding_unassigned = crate::handoff::HandoffBinding {
            machine_id: "mac-studio".into(),
            workspace_id: "ws-core".into(),
            entity_kind: crate::handoff::HandoffEntityKind::Thread,
            entity_id: "th-unassigned".into(),
            revision: "rev-2".into(),
        };
        HandoffStore::global()
            .create(
                &owner,
                binding_unassigned,
                Some("Desktop-only handoff".into()),
                Some("Desktop draft".into()),
            )
            .unwrap();

        // Device A is recently active, but has NO handoffs attributed to dev-a.
        let preview_a = store.build_revoke_preview(&owner, &dev_a, "Phone A", true, vec![]);
        assert!(preview_a.recently_active);
        assert!(preview_a.pending_handoffs.is_empty());
        assert_eq!(preview_a.total_affected, 0);

        // Device B's preview sees ONLY Device B's handoff (not the unassigned one).
        let preview_b = store.build_revoke_preview(&owner, &dev_b, "Phone B", false, vec![]);
        assert_eq!(preview_b.pending_handoffs.len(), 1);
        assert_eq!(preview_b.pending_handoffs[0].title, "Device B question");
        assert_eq!(preview_b.total_affected, 1);
    }

    #[test]
    fn rfc3339_parser_and_device_recency_work_accurately() {
        assert_eq!(parse_rfc3339_epoch_secs("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339_epoch_secs("2026-12-20T18:00:00+00:00"),
            Some(1_797_789_600)
        );
        assert!(!is_device_recently_active(
            "2020-01-01T00:00:00Z",
            None,
            600
        ));
        assert!(is_device_recently_active(
            "2020-01-01T00:00:00Z",
            Some(now_epoch_secs()),
            600
        ));
    }

    #[test]
    fn computer_diagnostics_stay_isolated_per_saved_origin() {
        let store = MobileOpsStore::new();
        let owner = Id::from("user-1");
        store
            .record_computer_diagnostic(
                &owner,
                RecordDiagnosticReq {
                    origin: "https://studio-a.tail1.ts.net".into(),
                    machine_id: Some("mac-a".into()),
                    status: "error".into(),
                    latency_ms: None,
                    last_error: Some("TLS pin mismatch".into()),
                    reconnect_count: 2,
                },
            )
            .unwrap();
        store
            .record_computer_diagnostic(
                &owner,
                RecordDiagnosticReq {
                    origin: "https://studio-b.tail1.ts.net".into(),
                    machine_id: Some("mac-b".into()),
                    status: "ok".into(),
                    latency_ms: Some(18),
                    last_error: None,
                    reconnect_count: 0,
                },
            )
            .unwrap();
        let list = store.list_computer_diagnostics(&owner);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].origin, "https://studio-a.tail1.ts.net");
        assert_eq!(list[0].last_error.as_deref(), Some("TLS pin mismatch"));
        assert_eq!(list[1].origin, "https://studio-b.tail1.ts.net");
        assert_eq!(list[1].last_error, None);
        assert_eq!(list[1].latency_ms, Some(18));
    }

    #[test]
    fn desktop_open_is_idempotent_across_reconnect_retries() {
        let store = MobileOpsStore::new();
        let owner = Id::from("user-1");
        let req = DesktopOpenRequest {
            machine_id: "ts:studio.tail1.ts.net:7700".into(),
            workspace_id: "ws-payments".into(),
            route: "ide/editor".into(),
            file_path: Some("src/main.rs".into()),
            line: Some(142),
            anchor: Some("diff-hunk-3".into()),
            idempotency_key: "open-key-1".into(),
        };
        let first = store
            .queue_desktop_open(&owner, req.clone(), "https://studio.tail1.ts.net")
            .unwrap();
        assert!(!first.idempotent_replay);
        assert!(first.desktop_url.contains("ws=ws-payments"));
        assert!(first.desktop_url.contains("line=142"));

        let second = store
            .queue_desktop_open(&owner, req, "https://studio.tail1.ts.net")
            .unwrap();
        assert!(second.idempotent_replay);
        assert_eq!(first.request_id, second.request_id);
        assert_eq!(store.list_desktop_opens(&owner).len(), 1);
    }
}
