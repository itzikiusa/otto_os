//! Machine-identity verification for remote commands (OT-36.02).
//!
//! Remote API/WS commands tag their intended target machine via
//! `X-Otto-Expected-Machine`, `X-Otto-Expected-Origin`, and optionally
//! `X-Otto-Expected-Fingerprint`. When a reconnect switches the underlying
//! host — even if both hosts share the exact same human label (e.g. "Studio") —
//! the server rejects mismatched commands with `409 Conflict` (`machine_identity_mismatch`)
//! so pending commands stay bound to the original host and require reselection.

use axum::http::HeaderMap;
use serde::{Deserialize, Serialize};

/// Expected machine identifier header sent by remote/mobile clients.
pub const HEADER_EXPECTED_MACHINE: &str = "x-otto-expected-machine";
/// Expected canonical origin header (`https://host[:port]`).
pub const HEADER_EXPECTED_ORIGIN: &str = "x-otto-expected-origin";
/// Expected SHA-256 certificate fingerprint header (64 hex chars, optional colons).
pub const HEADER_EXPECTED_FINGERPRINT: &str = "x-otto-expected-fingerprint";

/// Stable identity of the Otto machine handling a request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineIdentity {
    pub machine_id: String,
    pub origin: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl MachineIdentity {
    /// Human-readable machine name shown beside sensitive mobile actions (OT-36.04).
    pub fn display_name(&self) -> String {
        if let Some(label) = self
            .label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return label.to_string();
        }
        let host = self
            .origin
            .trim()
            .strip_prefix("https://")
            .or_else(|| self.origin.trim().strip_prefix("http://"))
            .and_then(|rest| rest.split(['/', ':']).next())
            .map(str::trim)
            .filter(|h| !h.is_empty() && *h != "127.0.0.1" && *h != "localhost");
        if let Some(h) = host {
            return h.split('.').next().unwrap_or(h).to_string();
        }
        self.machine_id.clone()
    }
}

/// Structured mismatch returned when a remote command targets a different machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineMismatchError {
    pub expected_machine_id: Option<String>,
    pub actual_machine_id: String,
    pub expected_origin: Option<String>,
    pub actual_origin: String,
    pub expected_fingerprint: Option<String>,
    pub actual_fingerprint: Option<String>,
    pub message: String,
}

/// Normalize an origin for case-insensitive host comparison without trailing slash.
pub fn normalize_origin(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() || trimmed.len() > 256 || trimmed.bytes().any(|b| b.is_ascii_control()) {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

/// Normalize a SHA-256 fingerprint (64 hex chars, with or without colons).
pub fn normalize_fingerprint(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let stripped = trimmed.replace(':', "");
    if stripped.len() != 64 || !stripped.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(stripped.to_ascii_lowercase())
}

/// Derive a stable machine identifier for this daemon when no explicit ID is injected.
pub fn default_machine_id(self_name: Option<&str>, port: u16) -> String {
    if let Ok(explicit) = std::env::var("OTTO_MACHINE_ID") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() && trimmed.len() <= 128 {
            return trimmed.to_string();
        }
    }
    if let Some(dns) = self_name.map(str::trim).filter(|s| !s.is_empty()) {
        return format!(
            "ts:{}:{port}",
            dns.trim_end_matches('.').to_ascii_lowercase()
        );
    }
    let host = std::env::var("HOSTNAME")
        .ok()
        .filter(|h| !h.trim().is_empty())
        .unwrap_or_else(|| "local-mac".to_string());
    let safe_host: String = host
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .take(64)
        .collect();
    let safe_host = if safe_host.is_empty() {
        "local-mac".to_string()
    } else {
        safe_host.to_ascii_lowercase()
    };
    format!("mac:{safe_host}:{port}")
}

fn header_str(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Verify any `X-Otto-Expected-*` machine-identity headers against `current`.
///
/// Human `label` is NEVER used to satisfy identity checks: two hosts with the
/// same label (e.g. "Studio") still fail with `MachineMismatchError` when their
/// `machine_id`, `origin`, or `fingerprint` differ.
pub fn verify_machine_headers(
    headers: &HeaderMap,
    current: &MachineIdentity,
) -> Result<(), Box<MachineMismatchError>> {
    let exp_machine = header_str(headers, HEADER_EXPECTED_MACHINE);
    let exp_origin = header_str(headers, HEADER_EXPECTED_ORIGIN);
    let exp_fp = header_str(headers, HEADER_EXPECTED_FINGERPRINT);

    if exp_machine.is_none() && exp_origin.is_none() && exp_fp.is_none() {
        return Ok(());
    }

    let machine_mismatch = exp_machine
        .as_deref()
        .is_some_and(|want| want != current.machine_id);

    let origin_mismatch = match (&exp_origin, normalize_origin(&current.origin)) {
        (Some(want), Some(actual)) => normalize_origin(want).as_deref() != Some(actual.as_str()),
        (Some(_), None) => true,
        (None, _) => false,
    };

    let fp_mismatch = match (
        &exp_fp,
        current
            .fingerprint
            .as_deref()
            .and_then(normalize_fingerprint),
    ) {
        (Some(want), Some(actual)) => {
            normalize_fingerprint(want).as_deref() != Some(actual.as_str())
        }
        (Some(_), None) => true,
        (None, _) => false,
    };

    if !machine_mismatch && !origin_mismatch && !fp_mismatch {
        return Ok(());
    }

    let expected_desc = exp_machine
        .as_deref()
        .or(exp_origin.as_deref())
        .unwrap_or("original host")
        .to_string();
    let actual_desc = format!("{} ({})", current.machine_id, current.origin);

    Err(Box::new(MachineMismatchError {
        expected_machine_id: exp_machine,
        actual_machine_id: current.machine_id.clone(),
        expected_origin: exp_origin,
        actual_origin: current.origin.clone(),
        expected_fingerprint: exp_fp,
        actual_fingerprint: current.fingerprint.clone(),
        message: format!(
            "Action blocked: this command targeted {expected_desc}, but the connection now points to {actual_desc}. Pending commands stay bound to the original host — reselect the computer before retrying."
        ),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn host_a() -> MachineIdentity {
        MachineIdentity {
            machine_id: "ts:studio-a.tail1.ts.net:7700".into(),
            origin: "https://studio-a.tail1.ts.net".into(),
            fingerprint: Some("aa".repeat(32)),
            label: Some("Studio".into()),
        }
    }

    fn host_b_same_label() -> MachineIdentity {
        MachineIdentity {
            machine_id: "ts:studio-b.tail1.ts.net:7700".into(),
            origin: "https://studio-b.tail1.ts.net".into(),
            fingerprint: Some("bb".repeat(32)),
            label: Some("Studio".into()),
        }
    }

    #[test]
    fn matching_identity_headers_succeed() {
        let current = host_a();
        let mut headers = HeaderMap::new();
        headers.insert(
            HEADER_EXPECTED_MACHINE,
            HeaderValue::from_str(&current.machine_id).unwrap(),
        );
        headers.insert(
            HEADER_EXPECTED_ORIGIN,
            HeaderValue::from_static("HTTPS://STUDIO-A.TAIL1.TS.NET/"),
        );
        let colon_fp = vec!["AA"; 32].join(":");
        headers.insert(
            HEADER_EXPECTED_FINGERPRINT,
            HeaderValue::from_str(&colon_fp).unwrap(),
        );
        assert!(verify_machine_headers(&headers, &current).is_ok());
    }

    #[test]
    fn matching_human_label_never_allows_cross_machine_command() {
        let a = host_a();
        let b = host_b_same_label();
        assert_eq!(a.label, b.label);

        let mut headers = HeaderMap::new();
        headers.insert(
            HEADER_EXPECTED_MACHINE,
            HeaderValue::from_str(&a.machine_id).unwrap(),
        );
        headers.insert(
            HEADER_EXPECTED_ORIGIN,
            HeaderValue::from_str(&a.origin).unwrap(),
        );
        headers.insert(
            HEADER_EXPECTED_FINGERPRINT,
            HeaderValue::from_str(a.fingerprint.as_deref().unwrap()).unwrap(),
        );

        let err = verify_machine_headers(&headers, &b).unwrap_err();
        assert_eq!(
            err.expected_machine_id.as_deref(),
            Some(a.machine_id.as_str())
        );
        assert_eq!(err.actual_machine_id, b.machine_id);
        assert!(err.message.contains("reselect"));
    }

    #[test]
    fn missing_headers_remain_backwards_compatible() {
        let headers = HeaderMap::new();
        assert!(verify_machine_headers(&headers, &host_a()).is_ok());
    }

    #[test]
    fn fingerprint_mismatch_alone_blocks_action() {
        let a = host_a();
        let mut headers = HeaderMap::new();
        headers.insert(
            HEADER_EXPECTED_FINGERPRINT,
            HeaderValue::from_str(&"cc".repeat(32)).unwrap(),
        );
        assert!(verify_machine_headers(&headers, &a).is_err());
    }
}
