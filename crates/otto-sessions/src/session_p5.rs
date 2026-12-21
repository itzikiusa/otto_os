//! Pass 5 session & terminal guardrails (OT-05.14, OT-05.15, OT-05.17,
//! OT-05.19, OT-05.20, OT-05.23).
//!
//! Pure, deterministic state machines shared by daemon session supervision and
//! unit-tested independently of PTY/socket I/O.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

/// Origin of an input action recorded in the session activity trail (OT-05.14).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputOrigin {
    Desktop,
    Phone,
    Room,
    Agent,
}

/// One entry in a session's input activity trail.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputTrailEntry {
    pub seq: u64,
    pub session_id: String,
    pub origin: InputOrigin,
    pub device_label: Option<String>,
    pub byte_count: usize,
    pub preview: String,
    pub timestamp_ms: u64,
}

/// Produce a compact, secret-redacted single-line preview of terminal input
/// bytes for the activity trail (OT-05.14).
pub fn redact_input_preview(raw_bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw_bytes);
    let mut cleaned = String::with_capacity(text.len().min(128));
    let mut in_esc = false;
    for ch in text.chars() {
        if in_esc {
            if ('@'..='~').contains(&ch) || ch == '\x07' {
                in_esc = false;
            }
            continue;
        }
        if ch == '\x1b' {
            in_esc = true;
            continue;
        }
        match ch {
            '\r' | '\n' => cleaned.push_str(" ↵ "),
            c if c.is_control() => {}
            c => cleaned.push(c),
        }
        if cleaned.len() >= 180 {
            break;
        }
    }
    // Redact obvious secret tokens / key=value assignments before storing.
    let redacted: Vec<String> = cleaned
        .split_whitespace()
        .map(|tok| {
            let lower = tok.to_ascii_lowercase();
            if tok.starts_with("sk-")
                || tok.starts_with("ghp_")
                || tok.starts_with("gho_")
                || tok.starts_with("github_pat_")
                || tok.starts_with("AKIA")
                || tok.starts_with("xox")
                || tok.starts_with("eyJ")
            {
                return "[REDACTED]".to_string();
            }
            if let Some((k, v)) = tok.split_once('=') {
                let kl = k.to_ascii_lowercase();
                if !v.is_empty()
                    && (kl.contains("token")
                        || kl.contains("secret")
                        || kl.contains("password")
                        || kl.contains("passwd")
                        || kl.contains("api_key")
                        || kl.contains("private_key"))
                {
                    return format!("{k}=[REDACTED]");
                }
            }
            if lower.contains("://") && lower.contains('@') {
                return "[REDACTED:url]".to_string();
            }
            tok.to_string()
        })
        .collect();
    let mut out = redacted.join(" ");
    if out.len() > 120 {
        out.truncate(out.floor_char_boundary(120));
    }
    out
}

/// Bounded per-session activity trail that marks phone-originated input and
/// deduplicates sequence IDs across reconnects (OT-05.14).
#[derive(Debug, Clone)]
pub struct SessionInputTrail {
    max_entries: usize,
    entries: VecDeque<InputTrailEntry>,
}

impl SessionInputTrail {
    pub fn new(max_entries: usize) -> Self {
        Self {
            max_entries: max_entries.max(1),
            entries: VecDeque::new(),
        }
    }

    /// Record an entry if `seq` has not already been recorded for this session.
    /// Returns `true` when appended, `false` when deduplicated.
    pub fn record(&mut self, entry: InputTrailEntry) -> bool {
        if self
            .entries
            .iter()
            .any(|e| e.seq == entry.seq && e.session_id == entry.session_id)
        {
            return false;
        }
        if self.entries.len() >= self.max_entries {
            self.entries.pop_front();
        }
        self.entries.push_back(entry);
        true
    }

    pub fn entries(&self) -> &VecDeque<InputTrailEntry> {
        &self.entries
    }

    pub fn phone_entries(&self) -> Vec<&InputTrailEntry> {
        self.entries
            .iter()
            .filter(|e| e.origin == InputOrigin::Phone)
            .collect()
    }
}

/// Scoped stay-awake mode for a session (OT-05.15).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum StayAwakeScope {
    Off,
    UntilBuildExits {
        build_id: String,
        command: String,
        armed_at_ms: u64,
    },
    Pinned,
}

/// Tracks a session's stay-awake hold so "until current build exits" releases
/// automatically on build completion without leaving the session permanently
/// pinned.
#[derive(Clone, Debug)]
pub struct BuildStayAwakeState {
    scope: StayAwakeScope,
    last_released_at_ms: Option<u64>,
    last_exit_code: Option<i32>,
}

impl Default for BuildStayAwakeState {
    fn default() -> Self {
        Self {
            scope: StayAwakeScope::Off,
            last_released_at_ms: None,
            last_exit_code: None,
        }
    }
}

impl BuildStayAwakeState {
    pub fn arm_until_build_exits(&mut self, build_id: String, command: String, now_ms: u64) {
        self.scope = StayAwakeScope::UntilBuildExits {
            build_id,
            command,
            armed_at_ms: now_ms,
        };
    }

    pub fn pin(&mut self) {
        self.scope = StayAwakeScope::Pinned;
    }

    pub fn clear(&mut self) {
        self.scope = StayAwakeScope::Off;
    }

    pub fn keeps_awake(&self) -> bool {
        !matches!(self.scope, StayAwakeScope::Off)
    }

    pub fn scope(&self) -> &StayAwakeScope {
        &self.scope
    }

    /// Notify that a build completed. Releases `UntilBuildExits` if `build_id`
    /// matches (or `build_id` is `None` for any active build), leaving `Pinned`
    /// untouched. Returns `true` if a build-scoped hold was released.
    pub fn on_build_exited(&mut self, build_id: Option<&str>, exit_code: i32, now_ms: u64) -> bool {
        let should_release = match &self.scope {
            StayAwakeScope::UntilBuildExits {
                build_id: active_id,
                ..
            } => build_id.is_none_or(|id| id == active_id),
            StayAwakeScope::Off | StayAwakeScope::Pinned => false,
        };
        if should_release {
            self.scope = StayAwakeScope::Off;
            self.last_released_at_ms = Some(now_ms);
            self.last_exit_code = Some(exit_code);
            true
        } else {
            false
        }
    }

    pub fn last_release(&self) -> Option<(u64, i32)> {
        Some((self.last_released_at_ms?, self.last_exit_code?))
    }
}

/// Active writer metadata on a live session (OT-05.17).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriterLeaseInfo {
    pub client_id: String,
    pub label: String,
    pub attached_at_ms: u64,
}

/// Recommended reattachment mode when attaching to a session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReattachOffer {
    /// No conflicting writer exists (or the requester already owns write).
    ReadWrite,
    /// Another writer is active: default to read-only reattachment and offer
    /// an explicit secondary takeover action.
    OfferReadOnly {
        active_writer: WriterLeaseInfo,
        allow_explicit_takeover: bool,
    },
}

/// Evaluate safe reattachment behavior for `requester_id` (OT-05.17).
pub fn evaluate_reattach(
    active_writer: Option<&WriterLeaseInfo>,
    requester_id: &str,
    requester_can_write: bool,
) -> ReattachOffer {
    match active_writer {
        Some(writer) if writer.client_id != requester_id => ReattachOffer::OfferReadOnly {
            active_writer: writer.clone(),
            allow_explicit_takeover: requester_can_write,
        },
        _ => ReattachOffer::ReadWrite,
    }
}

/// Detects DEC private mode 2004 (bracketed paste) changes across reconnects
/// (OT-05.19).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BracketedPasteModeTracker {
    enabled: bool,
    before_disconnect: Option<bool>,
    changed_during_reconnect: bool,
}

impl BracketedPasteModeTracker {
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn changed_during_reconnect(&self) -> bool {
        self.changed_during_reconnect
    }

    pub fn mode_before_disconnect(&self) -> Option<bool> {
        self.before_disconnect
    }

    /// Scan PTY output bytes for `\x1b[?2004h` (enable) and `\x1b[?2004l`
    /// (disable), applying the last transition in stream order.
    pub fn observe_output(&mut self, bytes: &[u8]) {
        const ENABLE: &[u8] = b"\x1b[?2004h";
        const DISABLE: &[u8] = b"\x1b[?2004l";
        let mut i = 0usize;
        while i + ENABLE.len() <= bytes.len() {
            let slice = &bytes[i..i + ENABLE.len()];
            if slice == ENABLE {
                self.enabled = true;
                i += ENABLE.len();
            } else if slice == DISABLE {
                self.enabled = false;
                i += DISABLE.len();
            } else {
                i += 1;
            }
        }
    }

    pub fn on_disconnect(&mut self) {
        self.before_disconnect = Some(self.enabled);
        self.changed_during_reconnect = false;
    }

    /// Inspect reconnected snapshot/stream bytes and report whether bracketed
    /// paste mode drifted from the pre-disconnect state.
    pub fn on_reconnect_snapshot(&mut self, snapshot_bytes: &[u8]) -> bool {
        let prev = self.before_disconnect.unwrap_or(self.enabled);
        // Reset before replaying snapshot so a snapshot without `?2004h`
        // accurately reflects disabled bracketed paste.
        self.enabled = false;
        self.observe_output(snapshot_bytes);
        self.changed_during_reconnect = self.enabled != prev;
        self.changed_during_reconnect
    }
}

/// Explicit distinction between healthy idle shell and broken shell
/// integration (OT-05.20).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellIntegrationState {
    Uninitialized,
    Healthy,
    IdleProcess,
    BrokenIntegration,
}

/// Monitors OSC 133 shell markers vs command submissions to distinguish broken
/// shell integration from a genuinely idle process.
#[derive(Clone, Debug, Default)]
pub struct ShellIntegrationMonitor {
    osc133_markers_seen: u32,
    commands_submitted: u32,
    unbalanced_c_without_d: u32,
    in_command: bool,
}

impl ShellIntegrationMonitor {
    pub fn on_osc133(&mut self, marker: char) {
        self.osc133_markers_seen = self.osc133_markers_seen.saturating_add(1);
        match marker {
            'A' => {
                if self.in_command {
                    self.unbalanced_c_without_d = self.unbalanced_c_without_d.saturating_add(1);
                    self.in_command = false;
                }
            }
            'C' => {
                self.in_command = true;
            }
            'D' => {
                self.in_command = false;
                self.unbalanced_c_without_d = 0;
            }
            _ => {}
        }
    }

    pub fn on_user_command_submitted(&mut self) {
        self.commands_submitted = self.commands_submitted.saturating_add(1);
    }

    pub fn state(&self, process_idle: bool) -> ShellIntegrationState {
        if self.unbalanced_c_without_d >= 2
            || (self.osc133_markers_seen == 0 && self.commands_submitted >= 2)
        {
            return ShellIntegrationState::BrokenIntegration;
        }
        if self.osc133_markers_seen == 0 {
            return ShellIntegrationState::Uninitialized;
        }
        if process_idle && !self.in_command {
            ShellIntegrationState::IdleProcess
        } else {
            ShellIntegrationState::Healthy
        }
    }
}

/// Mutes repeated BEL (`\x07`) alerts until the next command boundary
/// (OT-05.23).
#[derive(Clone, Debug)]
pub struct BellMuter {
    allow_before_mute: u32,
    bells_in_epoch: u32,
    muted_in_epoch: u32,
}

impl Default for BellMuter {
    fn default() -> Self {
        Self::new(1)
    }
}

impl BellMuter {
    pub fn new(allow_before_mute: u32) -> Self {
        Self {
            allow_before_mute: allow_before_mute.max(1),
            bells_in_epoch: 0,
            muted_in_epoch: 0,
        }
    }

    /// Record a bell. Returns `true` if the bell should alert, `false` if muted.
    pub fn on_bell(&mut self) -> bool {
        self.bells_in_epoch = self.bells_in_epoch.saturating_add(1);
        if self.bells_in_epoch <= self.allow_before_mute {
            true
        } else {
            self.muted_in_epoch = self.muted_in_epoch.saturating_add(1);
            false
        }
    }

    /// Reset mute state on the next command submission or OSC 133 B/C boundary.
    pub fn on_next_command(&mut self) {
        self.bells_in_epoch = 0;
        self.muted_in_epoch = 0;
    }

    pub fn is_muted(&self) -> bool {
        self.bells_in_epoch >= self.allow_before_mute
    }

    pub fn muted_count(&self) -> u32 {
        self.muted_in_epoch
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_stops_on_a_complete_utf8_character() {
        for suffix in ["é", "界", "🕑"] {
            let text = format!("{}{suffix}", "a".repeat(119));
            assert_eq!(redact_input_preview(text.as_bytes()), "a".repeat(119));
        }
        let fits = format!("{}é", "a".repeat(118));
        assert_eq!(redact_input_preview(fits.as_bytes()), fits);
        let mut invalid = vec![b'a'; 119];
        invalid.push(0xff);
        assert_eq!(redact_input_preview(&invalid), "a".repeat(119));
    }

    #[test]
    fn phone_input_trail_marks_origin_and_deduplicates_on_reconnect() {
        let mut trail = SessionInputTrail::new(16);
        let phone = InputTrailEntry {
            seq: 1,
            session_id: "sess-a".into(),
            origin: InputOrigin::Phone,
            device_label: Some("iPhone".into()),
            byte_count: 11,
            preview: "cargo check".into(),
            timestamp_ms: 1000,
        };
        assert!(trail.record(phone.clone()));
        assert!(!trail.record(phone), "reconnect must not duplicate seq");
        assert!(trail.record(InputTrailEntry {
            seq: 2,
            session_id: "sess-a".into(),
            origin: InputOrigin::Desktop,
            device_label: None,
            byte_count: 6,
            preview: "git st".into(),
            timestamp_ms: 2000,
        }));
        assert_eq!(trail.entries().len(), 2);
        assert_eq!(trail.phone_entries().len(), 1);
        assert_eq!(
            trail.phone_entries()[0].device_label.as_deref(),
            Some("iPhone")
        );
    }

    #[test]
    fn stay_awake_until_build_exits_releases_automatically() {
        let mut awake = BuildStayAwakeState::default();
        assert!(!awake.keeps_awake());
        awake.arm_until_build_exits("b-1".into(), "cargo build --release".into(), 100);
        assert!(awake.keeps_awake());
        // Unrelated build exit does not release.
        assert!(!awake.on_build_exited(Some("b-other"), 0, 200));
        assert!(awake.keeps_awake());
        // Matching build exit releases automatically.
        assert!(awake.on_build_exited(Some("b-1"), 0, 300));
        assert!(!awake.keeps_awake());
        assert_eq!(awake.last_release(), Some((300, 0)));
    }

    #[test]
    fn reattach_offers_read_only_when_other_writer_active() {
        let writer = WriterLeaseInfo {
            client_id: "desktop-1".into(),
            label: "Desktop window".into(),
            attached_at_ms: 500,
        };
        assert_eq!(
            evaluate_reattach(Some(&writer), "desktop-1", true),
            ReattachOffer::ReadWrite
        );
        assert_eq!(
            evaluate_reattach(Some(&writer), "desktop-2", true),
            ReattachOffer::OfferReadOnly {
                active_writer: writer.clone(),
                allow_explicit_takeover: true,
            }
        );
        assert_eq!(
            evaluate_reattach(Some(&writer), "viewer-1", false),
            ReattachOffer::OfferReadOnly {
                active_writer: writer,
                allow_explicit_takeover: false,
            }
        );
    }

    #[test]
    fn bracketed_paste_detects_mode_change_during_reconnect() {
        let mut bp = BracketedPasteModeTracker::default();
        bp.observe_output(b"ready\x1b[?2004h");
        assert!(bp.is_enabled());
        bp.on_disconnect();
        // Snapshot after reconnect no longer has mode 2004 enabled.
        assert!(bp.on_reconnect_snapshot(b"shell reset\n"));
        assert!(!bp.is_enabled());
        assert!(bp.changed_during_reconnect());
        assert_eq!(bp.mode_before_disconnect(), Some(true));
    }

    #[test]
    fn broken_shell_integration_is_separate_from_idle_process() {
        let mut healthy = ShellIntegrationMonitor::default();
        healthy.on_osc133('A');
        healthy.on_osc133('C');
        healthy.on_osc133('D');
        assert_eq!(healthy.state(true), ShellIntegrationState::IdleProcess);

        let mut broken = ShellIntegrationMonitor::default();
        broken.on_user_command_submitted();
        broken.on_user_command_submitted();
        assert_eq!(broken.state(true), ShellIntegrationState::BrokenIntegration);
    }

    #[test]
    fn bell_muter_mutes_repeated_bells_until_next_command() {
        let mut muter = BellMuter::new(1);
        assert!(muter.on_bell(), "first bell alerts");
        assert!(!muter.on_bell(), "second bell is muted");
        assert!(!muter.on_bell(), "third bell is muted");
        assert_eq!(muter.muted_count(), 2);
        muter.on_next_command();
        assert_eq!(muter.muted_count(), 0);
        assert!(muter.on_bell(), "next command unmutes bell");
    }
}
