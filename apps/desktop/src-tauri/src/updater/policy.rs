//! Updater reliability policies (OT-38.11, OT-38.12, OT-38.13, OT-38.15,
//! OT-38.16, OT-38.17):
//! - Preview update compatibility with installed plugins
//! - Bandwidth cap policy during active calls
//! - Release-identity validation before resuming partial downloads
//! - User-selected restart deferrals persisted across launches
//! - Repeated background update failure explanation for Settings
//! - Release notes filtered by enabled modules with command/setting deep-links

use std::path::Path;

use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::ErrorKind;

// ============================================================================
// OT-38.11: Installed plugin compatibility preview
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginCompatStatus {
    Compatible,
    NeedsUpdate,
    Incompatible,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginManifestEntry {
    #[serde(alias = "slug")]
    pub id: String,
    pub name: String,
    #[serde(default = "default_plugin_version")]
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_otto_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_otto_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_version: Option<u32>,
}

fn default_plugin_version() -> String {
    "0.0.0".into()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginCompatEntry {
    pub id: String,
    pub name: String,
    pub version: String,
    pub status: PluginCompatStatus,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginCompatibilityReport {
    pub target_version: String,
    pub target_api_version: u32,
    pub compatible_count: usize,
    pub needs_update_count: usize,
    pub incompatible_count: usize,
    pub unknown_count: usize,
    pub safe_to_update: bool,
    pub plugins: Vec<PluginCompatEntry>,
}

/// Evaluate compatibility of a list of installed plugin manifests against a
/// candidate Otto release version & API version (OT-38.11).
pub fn evaluate_plugin_compatibility(
    manifests: &[PluginManifestEntry],
    target_version: &str,
    target_api_version: u32,
) -> PluginCompatibilityReport {
    let parsed_target = Version::parse(target_version.trim_start_matches('v')).ok();
    let mut plugins = Vec::with_capacity(manifests.len());
    let mut compatible_count = 0usize;
    let mut needs_update_count = 0usize;
    let mut incompatible_count = 0usize;
    let mut unknown_count = 0usize;

    for m in manifests {
        let (status, detail) = if let Some(p_api) = m.api_version {
            if p_api != target_api_version {
                (
                    PluginCompatStatus::Incompatible,
                    format!(
                        "Requires plugin API v{p_api}, but Otto {target_version} uses API v{target_api_version}."
                    ),
                )
            } else {
                check_version_bounds(m, parsed_target.as_ref(), target_version)
            }
        } else {
            check_version_bounds(m, parsed_target.as_ref(), target_version)
        };

        match status {
            PluginCompatStatus::Compatible => compatible_count += 1,
            PluginCompatStatus::NeedsUpdate => needs_update_count += 1,
            PluginCompatStatus::Incompatible => incompatible_count += 1,
            PluginCompatStatus::Unknown => unknown_count += 1,
        }

        plugins.push(PluginCompatEntry {
            id: m.id.clone(),
            name: m.name.clone(),
            version: m.version.clone(),
            status,
            detail,
        });
    }

    PluginCompatibilityReport {
        target_version: target_version.to_string(),
        target_api_version,
        compatible_count,
        needs_update_count,
        incompatible_count,
        unknown_count,
        safe_to_update: incompatible_count == 0,
        plugins,
    }
}

fn check_version_bounds(
    m: &PluginManifestEntry,
    parsed_target: Option<&Version>,
    target_version: &str,
) -> (PluginCompatStatus, String) {
    let Some(target) = parsed_target else {
        return (
            PluginCompatStatus::Unknown,
            format!("Could not parse target Otto version {target_version}."),
        );
    };
    if let Some(ref min_s) = m.min_otto_version {
        if let Ok(min_v) = Version::parse(min_s.trim_start_matches('v')) {
            if target < &min_v {
                return (
                    PluginCompatStatus::Incompatible,
                    format!("Requires Otto >= {min_s} (target is {target_version})."),
                );
            }
        }
    }
    if let Some(ref max_s) = m.max_otto_version {
        if let Ok(max_v) = Version::parse(max_s.trim_start_matches('v')) {
            if target > &max_v {
                return (
                    PluginCompatStatus::NeedsUpdate,
                    format!(
                        "Tested up to Otto {max_s}; check for a plugin update before restarting."
                    ),
                );
            }
        }
    }
    if m.min_otto_version.is_none() && m.max_otto_version.is_none() && m.api_version.is_none() {
        return (
            PluginCompatStatus::Unknown,
            "Plugin manifest does not declare Otto compatibility bounds.".into(),
        );
    }
    (
        PluginCompatStatus::Compatible,
        format!("Compatible with Otto {target_version}."),
    )
}

/// Scan plugin directories for installed Otto plugins (`otto-plugin.json`,
/// `otto-ide-plugin.json`, or legacy `manifest.json`) and evaluate their
/// compatibility against `target_version` (OT-38.11).
pub fn preview_plugin_compatibility_in_dirs(
    dirs: &[&Path],
    target_version: &str,
    target_api_version: u32,
) -> PluginCompatibilityReport {
    let mut manifests = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();
    const MANIFEST_NAMES: &[&str] = &["otto-plugin.json", "otto-ide-plugin.json", "manifest.json"];

    for root in dirs {
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let pdir = entry.path();
            if !pdir.is_dir() {
                continue;
            }
            for filename in MANIFEST_NAMES {
                let manifest_path = pdir.join(filename);
                let Ok(bytes) = std::fs::read(&manifest_path) else {
                    continue;
                };
                if let Ok(parsed) = serde_json::from_slice::<PluginManifestEntry>(&bytes) {
                    if seen_ids.insert(parsed.id.clone()) {
                        manifests.push(parsed);
                    }
                    break;
                }
            }
        }
    }
    manifests.sort_by(|a, b| a.id.cmp(&b.id));
    evaluate_plugin_compatibility(&manifests, target_version, target_api_version)
}

/// Resolve plugin roots matching `otto-server/src/boot/build.rs`:
/// `OTTO_PLUGINS_HOME` (if configured), then `~/otto-plugins`, then
/// `<data_dir>/plugins` (OT-38.11).
pub fn resolve_plugin_dirs(
    env_plugins_home: Option<&std::ffi::OsStr>,
    home_dir: Option<&Path>,
    data_dir: &Path,
) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    if let Some(raw) = env_plugins_home.filter(|v| !v.is_empty()) {
        let p = std::path::PathBuf::from(raw);
        let resolved = if let Some(s) = raw.to_str() {
            if let Some(rest) = s.strip_prefix("~/") {
                home_dir.map(|h| h.join(rest)).unwrap_or_else(|| p.clone())
            } else if s == "~" {
                home_dir.map(Path::to_path_buf).unwrap_or_else(|| p.clone())
            } else {
                p
            }
        } else {
            p
        };
        out.push(resolved);
    }
    if let Some(hp) = home_dir {
        let def = hp.join("otto-plugins");
        if !out.contains(&def) {
            out.push(def);
        }
    }
    let data_plugins = data_dir.join("plugins");
    if !out.contains(&data_plugins) {
        out.push(data_plugins);
    }
    out
}

/// Read installed plugin manifests from `OTTO_PLUGINS_HOME` (when configured),
/// `~/otto-plugins/*`, and `<data_dir>/plugins/*`, then evaluate compatibility
/// against `target_version` (OT-38.11).
pub fn preview_plugin_compatibility(
    data_dir: &Path,
    target_version: &str,
    target_api_version: u32,
) -> PluginCompatibilityReport {
    let env_home = std::env::var_os("OTTO_PLUGINS_HOME");
    let home = dirs::home_dir();
    let dirs_buf = resolve_plugin_dirs(env_home.as_deref(), home.as_deref(), data_dir);
    let dirs_vec: Vec<&Path> = dirs_buf.iter().map(std::path::PathBuf::as_path).collect();
    preview_plugin_compatibility_in_dirs(&dirs_vec, target_version, target_api_version)
}

// ============================================================================
// OT-38.12: Download bandwidth cap during active calls
// ============================================================================

/// Default bandwidth cap applied while a voice/video call or room is active
/// (512 KiB/s) so background update downloads never starve real-time media.
pub const DEFAULT_ACTIVE_CALL_CAP_KBPS: u32 = 512;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BandwidthCap {
    /// Optional explicit user cap in KiB/s (`None` = unlimited when idle).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manual_kbps: Option<u32>,
    /// Cap applied automatically when `active_call` is true (KiB/s).
    #[serde(default = "default_active_call_cap_kbps")]
    pub active_call_kbps: u32,
    /// Whether an active voice/video room or call is currently in progress.
    #[serde(default)]
    pub active_call: bool,
}

fn default_active_call_cap_kbps() -> u32 {
    DEFAULT_ACTIVE_CALL_CAP_KBPS
}

impl Default for BandwidthCap {
    fn default() -> Self {
        Self {
            manual_kbps: None,
            active_call_kbps: DEFAULT_ACTIVE_CALL_CAP_KBPS,
            active_call: false,
        }
    }
}

impl BandwidthCap {
    /// Effective byte-per-second limit right now (`None` = unthrottled).
    /// During an active call, applies the stricter of `active_call_kbps` and
    /// any explicit `manual_kbps`.
    pub fn effective_bytes_per_sec(&self) -> Option<u64> {
        let cap_kbps = match (self.active_call, self.manual_kbps) {
            (true, Some(m)) => Some(m.min(self.active_call_kbps.max(32))),
            (true, None) => Some(self.active_call_kbps.max(32)),
            (false, Some(m)) if m > 0 => Some(m),
            _ => None,
        };
        cap_kbps.map(|k| u64::from(k) * 1024)
    }
}

// ============================================================================
// OT-38.13: Resuming partial downloads only after validating release identity
// ============================================================================

/// Persisted identity metadata paired with `<updates>/partial.bin`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartialDownloadMeta {
    pub version: String,
    pub url: String,
    pub signature_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_size: Option<u64>,
    pub received_bytes: u64,
}

/// Outcome of validating an existing partial download before sending a `Range`
/// request (OT-38.13).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum PartialResumeDecision {
    Resume { offset_bytes: u64 },
    RestartFresh { reason: String },
}

pub fn sha256_hex(input: &str) -> String {
    let digest = Sha256::digest(input.as_bytes());
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Validate that a partial file on disk belongs to the EXACT candidate release
/// (same version, same download URL, same signature digest, consistent ETag,
/// and exact byte length) before resuming via HTTP `Range` (OT-38.13).
pub fn validate_partial_resume(
    meta: &PartialDownloadMeta,
    actual_file_len: u64,
    candidate_version: &str,
    candidate_url: &str,
    candidate_signature: &str,
    candidate_etag: Option<&str>,
) -> PartialResumeDecision {
    if actual_file_len == 0 || meta.received_bytes == 0 {
        return PartialResumeDecision::RestartFresh {
            reason: "Partial file is empty.".into(),
        };
    }
    if meta.version != candidate_version {
        return PartialResumeDecision::RestartFresh {
            reason: format!(
                "Partial file belongs to release {} instead of {}.",
                meta.version, candidate_version
            ),
        };
    }
    if meta.url != candidate_url {
        return PartialResumeDecision::RestartFresh {
            reason: "Partial file URL does not match candidate release URL.".into(),
        };
    }
    let expected_sig_hash = sha256_hex(candidate_signature);
    if meta.signature_sha256 != expected_sig_hash {
        return PartialResumeDecision::RestartFresh {
            reason: "Partial file signature identity does not match candidate release.".into(),
        };
    }
    if let (Some(prev_etag), Some(cur_etag)) = (meta.etag.as_deref(), candidate_etag) {
        if prev_etag != cur_etag {
            return PartialResumeDecision::RestartFresh {
                reason: "Remote artifact ETag changed since partial download started.".into(),
            };
        }
    }
    if actual_file_len != meta.received_bytes {
        return PartialResumeDecision::RestartFresh {
            reason: format!(
                "Partial file size on disk ({actual_file_len} bytes) does not match recorded offset ({} bytes).",
                meta.received_bytes
            ),
        };
    }
    if let Some(total) = meta.expected_size {
        if actual_file_len > total {
            return PartialResumeDecision::RestartFresh {
                reason: "Partial file exceeds expected release archive size.".into(),
            };
        }
    }
    PartialResumeDecision::Resume {
        offset_bytes: actual_file_len,
    }
}

// ============================================================================
// OT-38.15: Persisted user-selected restart deferrals across launches
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeferralReason {
    ForHours,
    UntilTomorrow,
    UntilIdle,
    UntilNextLaunch,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestartDeferral {
    pub version: String,
    /// Unix timestamp (seconds) until which restart prompts stay quiet.
    pub until_epoch_secs: i64,
    pub reason: DeferralReason,
    pub set_at: i64,
}

impl RestartDeferral {
    /// True while this deferral still applies to `staged_version` at `now_secs`.
    pub fn is_active_for(&self, staged_version: &str, now_secs: i64) -> bool {
        self.version == staged_version && now_secs < self.until_epoch_secs
    }
}

// ============================================================================
// OT-38.16: Repeated background update failure explanation in Settings
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackgroundFailureRecord {
    pub at: i64,
    pub kind: String,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackgroundFailureHistory {
    pub consecutive_failures: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_failed_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_failed_at: Option<i64>,
    /// Last actual successful updater check/contact timestamp (OT-38.27).
    /// Remains `None` if no background check ever succeeded (never conflated
    /// with `last_failed_at`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_successful_contact_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_message: Option<String>,
    #[serde(default)]
    pub recent: Vec<BackgroundFailureRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explanation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remediation: Option<String>,
}

impl BackgroundFailureHistory {
    pub fn record(&mut self, kind: ErrorKind, message: &str, now_secs: i64) {
        let kind_str = error_kind_label(kind).to_string();
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        if self.first_failed_at.is_none() {
            self.first_failed_at = Some(now_secs);
        }
        self.last_failed_at = Some(now_secs);
        self.last_error_kind = Some(kind_str.clone());
        self.last_message = Some(message.to_string());
        self.recent.push(BackgroundFailureRecord {
            at: now_secs,
            kind: kind_str,
            message: message.to_string(),
        });
        if self.recent.len() > 8 {
            let overflow = self.recent.len() - 8;
            self.recent.drain(0..overflow);
        }
        let (explanation, remediation) = explain_failure(self.consecutive_failures, kind, message);
        self.explanation = Some(explanation);
        self.remediation = Some(remediation);
    }

    pub fn record_success(&mut self, now_secs: i64) {
        self.last_successful_contact_at = Some(now_secs);
        self.consecutive_failures = 0;
        self.first_failed_at = None;
        self.last_failed_at = None;
        self.last_error_kind = None;
        self.last_message = None;
        self.recent.clear();
        self.explanation = None;
        self.remediation = None;
    }

    #[allow(dead_code)]
    pub fn clear(&mut self) {
        let last_ok = self.last_successful_contact_at;
        *self = Self::default();
        self.last_successful_contact_at = last_ok;
    }

    #[allow(dead_code)]
    pub fn is_repeated(&self) -> bool {
        self.consecutive_failures >= 2
    }
}

fn error_kind_label(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::Offline => "offline",
        ErrorKind::Blocked => "blocked",
        ErrorKind::Disk => "disk",
        ErrorKind::Verify => "verify",
        ErrorKind::Failed => "failed",
    }
}

fn explain_failure(count: u32, kind: ErrorKind, message: &str) -> (String, String) {
    let prefix = if count == 1 {
        "Last background update check failed".to_string()
    } else {
        format!("{count} consecutive background update attempts failed")
    };
    match kind {
        ErrorKind::Offline => (
            format!("{prefix} because GitHub release hosts could not be reached ({message})."),
            "Check your network connection, VPN, or corporate proxy rules for github.com and objects.githubusercontent.com."
                .into(),
        ),
        ErrorKind::Disk => (
            format!("{prefix} due to low free disk space ({message})."),
            "Free disk space in Settings > Storage so staging, rollback, and local drafts all fit."
                .into(),
        ),
        ErrorKind::Verify => (
            format!("{prefix} because signature or release verification failed ({message})."),
            "Otto refused the unverified download to protect your installation. Retry later or download the signed release manually."
                .into(),
        ),
        ErrorKind::Blocked => (
            format!("{prefix} because this copy of Otto cannot be updated in place ({message})."),
            "Move Otto.app into /Applications or ~/Applications and relaunch.".into(),
        ),
        ErrorKind::Failed => (
            format!("{prefix}: {message}."),
            "Run a manual Check for Updates in Settings > Updates or inspect the updater log."
                .into(),
        ),
    }
}

// ============================================================================
// OT-38.17: Module-filtered release notes with command/setting deep-links
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseNoteItem {
    pub module: String,
    pub title: String,
    pub summary: String,
    pub deep_link_route: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setting_key: Option<String>,
}

/// Parse markdown release notes into structured items, filter them to the
/// user's enabled modules (always retaining `core`/`desktop` reliability and
/// security changes), and attach a canonical deep-link route + command or
/// setting key to every change (OT-38.17).
pub fn filter_release_notes(
    notes_markdown: &str,
    enabled_modules: &[String],
) -> Vec<ReleaseNoteItem> {
    let mut items = Vec::new();
    let mut current_section = "core".to_string();

    for raw_line in notes_markdown.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(heading) = line.strip_prefix("##") {
            let clean = heading.trim_start_matches('#').trim();
            current_section = infer_module_from_text(clean);
            continue;
        }
        let bullet = line
            .strip_prefix("- ")
            .or_else(|| line.strip_prefix("* "))
            .map(str::trim);
        let Some(body) = bullet else { continue };
        if body.is_empty() {
            continue;
        }
        let (explicit_module, rest) = extract_bracket_tag(body);
        let module = explicit_module
            .map(|m| canonical_module(&m))
            .unwrap_or_else(|| {
                let inferred = infer_module_from_text(rest);
                if inferred == "core" {
                    current_section.clone()
                } else {
                    inferred
                }
            });

        let always_visible = matches!(module.as_str(), "core" | "desktop" | "updates");
        let enabled = always_visible
            || enabled_modules
                .iter()
                .any(|m| canonical_module(m) == module);
        if !enabled {
            continue;
        }

        let (title, summary) = split_title_summary(rest);
        let (deep_link_route, command_id, setting_key) = deep_link_for(&module, rest);
        items.push(ReleaseNoteItem {
            module,
            title,
            summary,
            deep_link_route,
            command_id,
            setting_key,
        });
    }

    items
}

fn extract_bracket_tag(text: &str) -> (Option<String>, &str) {
    if let Some(rest) = text.strip_prefix('[') {
        if let Some((tag, after)) = rest.split_once(']') {
            let trimmed = tag.trim();
            if !trimmed.is_empty() && trimmed.len() <= 32 {
                return (
                    Some(trimmed.to_string()),
                    after.trim_start_matches([':', ' ', '-', '—']),
                );
            }
        }
    }
    (None, text)
}

fn canonical_module(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "git" | "prs" | "reviews" => "git".into(),
        "ide" | "editor" | "debugger" => "ide".into(),
        "database" | "db" | "sql" => "database".into(),
        "kubernetes" | "k8s" => "kubernetes".into(),
        "aws" => "aws".into(),
        "jenkins" | "ci" => "jenkins".into(),
        "workflows" | "automation" | "scheduled-tasks" => "workflows".into(),
        "threads" | "agents" | "sessions" => "threads".into(),
        "vault" | "notes" => "vault".into(),
        "updates" | "updater" => "updates".into(),
        "telemetry" | "diagnostics" => "telemetry".into(),
        "shortcuts" | "keyboard" => "shortcuts".into(),
        "desktop" | "window" | "windows" | "tray" => "desktop".into(),
        "storage" | "disk" => "storage".into(),
        "plugins" => "plugins".into(),
        other => other.to_string(),
    }
}

fn infer_module_from_text(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    for (needle, module) in [
        ("kubernetes", "kubernetes"),
        ("k8s", "kubernetes"),
        ("jenkins", "jenkins"),
        ("database", "database"),
        ("sqlite", "storage"),
        ("storage", "storage"),
        ("disk", "storage"),
        ("workflow", "workflows"),
        ("shortcut", "shortcuts"),
        ("telemetry", "telemetry"),
        ("diagnostic", "telemetry"),
        ("plugin", "plugins"),
        ("update", "updates"),
        ("thread", "threads"),
        ("session", "threads"),
        ("vault", "vault"),
        ("git", "git"),
        ("ide", "ide"),
        ("aws", "aws"),
        ("window", "desktop"),
        ("daemon", "desktop"),
    ] {
        if lower.contains(needle) {
            return module.into();
        }
    }
    "core".into()
}

fn split_title_summary(text: &str) -> (String, String) {
    if let Some((a, b)) = text
        .split_once(" — ")
        .or_else(|| text.split_once(": "))
        .or_else(|| text.split_once(" - "))
    {
        (a.trim().to_string(), b.trim().to_string())
    } else {
        (text.trim().to_string(), text.trim().to_string())
    }
}

fn deep_link_for(module: &str, text: &str) -> (String, Option<String>, Option<String>) {
    let lower = text.to_ascii_lowercase();
    match module {
        "updates" => (
            "settings/updates".into(),
            Some("check-updates".into()),
            Some("updates.auto_install".into()),
        ),
        "storage" => (
            "settings/storage".into(),
            Some("open-storage-settings".into()),
            Some("storage.headroom".into()),
        ),
        "telemetry" => (
            "settings/telemetry".into(),
            Some("open-telemetry-diagnostics".into()),
            Some("telemetry.enabled".into()),
        ),
        "shortcuts" => (
            "settings/shortcuts".into(),
            Some("open-shortcuts".into()),
            Some("shortcuts.global".into()),
        ),
        "plugins" => (
            "plugins".into(),
            Some("open-plugins".into()),
            Some("plugins.compatibility".into()),
        ),
        "git" => ("git".into(), Some("go-git".into()), None),
        "ide" => ("ide".into(), Some("go-ide".into()), None),
        "database" => ("database".into(), Some("go-database".into()), None),
        "kubernetes" => ("kubernetes".into(), Some("go-kubernetes".into()), None),
        "aws" => ("aws".into(), Some("go-aws".into()), None),
        "jenkins" => ("jenkins".into(), Some("go-jenkins".into()), None),
        "workflows" => ("workflows".into(), Some("go-workflows".into()), None),
        "threads" => ("threads".into(), Some("new-session".into()), None),
        "vault" => ("vault".into(), Some("go-vault".into()), None),
        "desktop" if lower.contains("window") => (
            "settings/appearance".into(),
            Some("recover-windows".into()),
            Some("desktop.windows".into()),
        ),
        _ => (
            "settings/updates".into(),
            Some("settings".into()),
            Some("desktop.reliability".into()),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_plugin_compatibility_across_bounds_and_api_version() {
        let dir = std::env::temp_dir().join(format!("otto-plugcompat-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (folder, json) in [
            (
                "ok-plugin",
                r#"{"id":"ok-plugin","name":"Team Perf","version":"1.2.0","min_otto_version":"0.8.0","max_otto_version":"0.9.0","api_version":1}"#,
            ),
            (
                "stale-plugin",
                r#"{"id":"stale-plugin","name":"Old Metrics","version":"0.4.0","max_otto_version":"0.8.5","api_version":1}"#,
            ),
            (
                "broken-plugin",
                r#"{"id":"broken-plugin","name":"Legacy Bridge","version":"0.1.0","api_version":2}"#,
            ),
        ] {
            let pdir = dir.join("plugins").join(folder);
            std::fs::create_dir_all(&pdir).unwrap();
            std::fs::write(pdir.join("manifest.json"), json).unwrap();
        }

        let report = preview_plugin_compatibility_in_dirs(&[&dir.join("plugins")], "0.8.7", 1);
        assert_eq!(report.compatible_count, 1);
        assert_eq!(report.needs_update_count, 1);
        assert_eq!(report.incompatible_count, 1);
        assert!(!report.safe_to_update);

        // Real Otto plugin manifest format (`otto-plugin.json` with `slug`, `exec`, `capabilities`).
        let otto_home = dir.join("otto-plugins");
        let real_plug = otto_home.join("team-performance");
        std::fs::create_dir_all(&real_plug).unwrap();
        std::fs::write(
            real_plug.join("otto-plugin.json"),
            r#"{"slug":"team-performance","name":"Team Performance","version":"1.0.0","exec":["node","server.mjs"],"capabilities":["repos:read"],"min_otto_version":"0.8.0","max_otto_version":"0.8.6","api_version":1}"#,
        )
        .unwrap();
        let real_report = preview_plugin_compatibility_in_dirs(&[&otto_home], "0.8.7", 1);
        assert_eq!(real_report.plugins.len(), 1);
        assert_eq!(real_report.plugins[0].id, "team-performance");
        assert_eq!(
            real_report.plugins[0].status,
            PluginCompatStatus::NeedsUpdate
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bandwidth_cap_throttles_during_active_calls_and_respects_manual_limit() {
        let mut cap = BandwidthCap::default();
        assert_eq!(cap.effective_bytes_per_sec(), None);

        cap.active_call = true;
        assert_eq!(
            cap.effective_bytes_per_sec(),
            Some(u64::from(DEFAULT_ACTIVE_CALL_CAP_KBPS) * 1024)
        );

        cap.manual_kbps = Some(256);
        assert_eq!(cap.effective_bytes_per_sec(), Some(256 * 1024));

        cap.active_call = false;
        assert_eq!(cap.effective_bytes_per_sec(), Some(256 * 1024));
    }

    #[test]
    fn resumes_partial_download_only_after_validating_release_identity() {
        let sig = "minisign-signature-payload-v1";
        let meta = PartialDownloadMeta {
            version: "0.8.7".into(),
            url: "https://github.com/o/r/releases/download/v0.8.7/Otto.tar.gz".into(),
            signature_sha256: sha256_hex(sig),
            etag: Some("\"etag-087\"".into()),
            expected_size: Some(10_000),
            received_bytes: 4_096,
        };

        assert_eq!(
            validate_partial_resume(
                &meta,
                4_096,
                "0.8.7",
                "https://github.com/o/r/releases/download/v0.8.7/Otto.tar.gz",
                sig,
                Some("\"etag-087\""),
            ),
            PartialResumeDecision::Resume {
                offset_bytes: 4_096
            }
        );

        // Wrong version -> must restart fresh.
        assert!(matches!(
            validate_partial_resume(
                &meta,
                4_096,
                "0.8.8",
                "https://github.com/o/r/releases/download/v0.8.7/Otto.tar.gz",
                sig,
                Some("\"etag-087\""),
            ),
            PartialResumeDecision::RestartFresh { .. }
        ));

        // Wrong signature -> must restart fresh.
        assert!(matches!(
            validate_partial_resume(
                &meta,
                4_096,
                "0.8.7",
                "https://github.com/o/r/releases/download/v0.8.7/Otto.tar.gz",
                "different-signature",
                Some("\"etag-087\""),
            ),
            PartialResumeDecision::RestartFresh { .. }
        ));

        // File length mismatch -> must restart fresh.
        assert!(matches!(
            validate_partial_resume(
                &meta,
                2_048,
                "0.8.7",
                "https://github.com/o/r/releases/download/v0.8.7/Otto.tar.gz",
                sig,
                Some("\"etag-087\""),
            ),
            PartialResumeDecision::RestartFresh { .. }
        ));
    }

    #[test]
    fn restart_deferral_and_repeated_background_failures_explain_state() {
        let deferral = RestartDeferral {
            version: "0.8.7".into(),
            until_epoch_secs: 2_000,
            reason: DeferralReason::ForHours,
            set_at: 1_000,
        };
        assert!(deferral.is_active_for("0.8.7", 1_500));
        assert!(!deferral.is_active_for("0.8.7", 2_000));
        assert!(!deferral.is_active_for("0.8.8", 1_500));

        let mut hist = BackgroundFailureHistory::default();
        hist.record(ErrorKind::Offline, "dns timeout", 1_000);
        assert!(!hist.is_repeated());
        hist.record(ErrorKind::Offline, "dns timeout", 2_800);
        assert!(hist.is_repeated());
        assert_eq!(hist.consecutive_failures, 2);
        assert!(hist
            .explanation
            .as_deref()
            .unwrap()
            .contains("2 consecutive background update attempts failed"));
        hist.clear();
        assert_eq!(hist.consecutive_failures, 0);
    }

    #[test]
    fn filters_release_notes_by_enabled_modules_and_attaches_deep_links() {
        let md = "\
## Highlights
- [git] Faster PR diff loading — streams hunks incrementally
- [kubernetes] Pod log tailing — keeps scroll anchor stable
- [updates] Bandwidth cap during active calls — avoids media jitter
";
        let filtered = filter_release_notes(md, &["git".into()]);
        assert_eq!(filtered.len(), 2, "{filtered:?}");
        assert_eq!(filtered[0].module, "git");
        assert_eq!(filtered[0].deep_link_route, "git");
        assert_eq!(filtered[0].command_id.as_deref(), Some("go-git"));
        assert_eq!(filtered[1].module, "updates");
        assert_eq!(filtered[1].deep_link_route, "settings/updates");
        assert_eq!(
            filtered[1].setting_key.as_deref(),
            Some("updates.auto_install")
        );
    }

    #[test]
    fn resolves_configured_otto_plugins_home_for_compatibility_preview_ot38_11() {
        let base = std::env::temp_dir().join(format!("otto-plugins-home-{}", std::process::id()));
        let custom_home = base.join("custom-plugins");
        let bad_plugin = custom_home.join("acme-legacy");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&bad_plugin).unwrap();
        std::fs::write(
            bad_plugin.join("otto-plugin.json"),
            r#"{"id":"acme-legacy","name":"Acme Legacy","version":"1.0.0","api_version":99}"#,
        )
        .unwrap();

        let dirs = resolve_plugin_dirs(
            Some(custom_home.as_os_str()),
            Some(base.as_path()),
            &base.join("data"),
        );
        assert_eq!(dirs[0], custom_home);
        let refs: Vec<&Path> = dirs.iter().map(std::path::PathBuf::as_path).collect();
        let report = preview_plugin_compatibility_in_dirs(&refs, "0.9.0", 1);
        assert!(!report.safe_to_update);
        assert_eq!(report.incompatible_count, 1);
        assert_eq!(report.plugins[0].id, "acme-legacy");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn failure_history_preserves_last_successful_contact_separately_from_failures_ot38_27() {
        let mut hist = BackgroundFailureHistory::default();
        // First failure ever: last_successful_contact_at must stay None (unknown).
        hist.record(ErrorKind::Offline, "dns timeout", 1_000);
        assert_eq!(hist.last_failed_at, Some(1_000));
        assert_eq!(hist.last_successful_contact_at, None);

        // Success at T=2000 clears failures and records real successful contact.
        hist.record_success(2_000);
        assert_eq!(hist.consecutive_failures, 0);
        assert_eq!(hist.last_successful_contact_at, Some(2_000));

        // Subsequent failure at T=3500 preserves last_successful_contact_at=2000 (not 3500!).
        hist.record(ErrorKind::Offline, "socket reset", 3_500);
        assert_eq!(hist.consecutive_failures, 1);
        assert_eq!(hist.last_failed_at, Some(3_500));
        assert_eq!(hist.last_successful_contact_at, Some(2_000));
    }
}
