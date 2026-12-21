//! Reviewed mid-session workspace decision updates (OT-07.02).
//!
//! Captures a baseline snapshot of workspace decisions/rules when an agent
//! session launches, detects mid-run edits, constructs a reviewable line-level
//! delta packet, requires explicit owner consent before delivering the update
//! on the next turn, and records the exact decision version used on every turn.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

use chrono::{DateTime, Utc};
use otto_core::api::WorkspaceContextConfig;
use otto_core::domain::Workspace;
use serde::{Deserialize, Serialize};

use crate::config;

/// Cap on tracked live sessions in memory so long-running daemons stay bounded.
const MAX_TRACKED_SESSIONS: usize = 512;

/// Immutable snapshot of the shared workspace rules/decisions active in a
/// running session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionSnapshot {
    pub workspace_id: String,
    pub context_version: i64,
    pub decisions_md: String,
    pub repo_rules_md: String,
    pub extra_context_md: String,
    pub goal_md: String,
    /// Deterministic fingerprint over all tracked decision/rule fields.
    pub fingerprint: String,
    pub captured_at: DateTime<Utc>,
}

impl DecisionSnapshot {
    pub fn from_config(workspace_id: &str, cfg: &WorkspaceContextConfig) -> Self {
        let decisions_md = normalize_block(&cfg.decisions_md);
        let repo_rules_md = normalize_block(&cfg.repo_rules_md);
        let extra_context_md = normalize_block(&cfg.extra_context_md);
        let goal_md = normalize_block(&cfg.goal_md);
        let fingerprint =
            compute_fingerprint(&decisions_md, &repo_rules_md, &extra_context_md, &goal_md);
        Self {
            workspace_id: workspace_id.to_string(),
            context_version: cfg.context_version,
            decisions_md,
            repo_rules_md,
            extra_context_md,
            goal_md,
            fingerprint,
            captured_at: Utc::now(),
        }
    }

    pub fn from_workspace(ws: &Workspace) -> Self {
        let cfg = config::from_settings(&ws.settings);
        Self::from_config(&ws.id, &cfg)
    }
}

/// Kind of change on a single rule/decision line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleChangeKind {
    Added,
    Removed,
    Modified,
}

/// One changed rule/decision line in a section delta.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleDiffLine {
    pub kind: RuleChangeKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

/// All line-level rule changes within one workspace context field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SectionDelta {
    pub field: String,
    pub label: String,
    pub changes: Vec<RuleDiffLine>,
}

/// Owner consent lifecycle for a mid-session decision delta packet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum UpdateConsentState {
    PendingReview,
    Approved {
        approved_by: String,
        approved_at: DateTime<Utc>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        applied_turn: Option<u64>,
    },
    Deferred {
        deferred_by: String,
        deferred_at: DateTime<Utc>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
}

/// Reviewable update packet produced when shared workspace decisions change
/// during a running agent session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionDeltaPacket {
    pub packet_id: String,
    pub session_id: String,
    pub workspace_id: String,
    pub from_version: i64,
    pub to_version: i64,
    pub from_fingerprint: String,
    pub to_fingerprint: String,
    pub sections: Vec<SectionDelta>,
    pub consent: UpdateConsentState,
    /// Human-readable diff shown to the owner when requesting consent.
    pub review_summary_md: String,
    /// Structured markdown update packet delivered to the agent on the next
    /// turn once the owner approves.
    pub agent_update_md: String,
    pub created_at: DateTime<Utc>,
}

/// Audit record of the exact decision version active for a session turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedDecisionVersion {
    pub turn_number: u64,
    pub context_version: i64,
    pub fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub packet_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_by: Option<String>,
    pub applied_at: DateTime<Utc>,
}

/// Approved update dequeued right before the next agent turn executes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedTurnUpdate {
    pub packet: DecisionDeltaPacket,
    pub version_record: AppliedDecisionVersion,
}

/// Outcome of preparing the next agent turn against the latest workspace rules
/// (OT-07.02). Connects workspace edits, owner consent, superseding-edit
/// invalidation, two-phase staged delivery, and post-send version-ledger
/// advancement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum TurnDecisionOutcome {
    Unchanged {
        active_version: i64,
        active_fingerprint: String,
    },
    NeedsOwnerConsent {
        packet: DecisionDeltaPacket,
    },
    /// Approved packet is ready to attach to the outbound turn prompt, but has
    /// NOT yet been recorded in `version_history` because the turn has not
    /// completed delivery yet (OT-07.02).
    Staged {
        packet: DecisionDeltaPacket,
        prompt_addon: String,
        turn_number: u64,
    },
    Delivered {
        update: AppliedTurnUpdate,
    },
}

/// Process-wide decision delta tracker shared by the production `Provisioner`
/// and the `otto-context` HTTP routes so launch baselines, workspace edits,
/// owner approvals, and next-turn deliveries always operate on one tracker.
pub fn global_decision_tracker() -> &'static Arc<SessionDecisionTracker> {
    static TRACKER: OnceLock<Arc<SessionDecisionTracker>> = OnceLock::new();
    TRACKER.get_or_init(|| Arc::new(SessionDecisionTracker::new()))
}

/// Compute a reviewable delta packet between a session's `baseline` snapshot
/// and the workspace's `current` snapshot. Returns `None` when no tracked
/// decision/rule text changed (strict no-op).
pub fn build_decision_delta(
    session_id: &str,
    baseline: &DecisionSnapshot,
    current: &DecisionSnapshot,
) -> Option<DecisionDeltaPacket> {
    if baseline.fingerprint == current.fingerprint {
        return None;
    }

    let fields = [
        (
            "decisions_md",
            "Workspace decisions",
            &baseline.decisions_md,
            &current.decisions_md,
        ),
        (
            "repo_rules_md",
            "Repo rules",
            &baseline.repo_rules_md,
            &current.repo_rules_md,
        ),
        (
            "extra_context_md",
            "Workspace instructions",
            &baseline.extra_context_md,
            &current.extra_context_md,
        ),
        (
            "goal_md",
            "Workspace goal",
            &baseline.goal_md,
            &current.goal_md,
        ),
    ];

    let mut sections = Vec::new();
    for (field, label, before, after) in fields {
        if before == after {
            continue;
        }
        let changes = diff_lines(before, after);
        if !changes.is_empty() {
            sections.push(SectionDelta {
                field: field.to_string(),
                label: label.to_string(),
                changes,
            });
        }
    }

    if sections.is_empty() {
        return None;
    }

    let packet_id = format!(
        "delta-{}-{}-{}",
        &baseline.fingerprint[..8],
        &current.fingerprint[..8],
        current.context_version
    );
    let review_summary_md = render_review_summary(
        baseline.context_version,
        current.context_version,
        &baseline.fingerprint,
        &current.fingerprint,
        &sections,
    );
    let agent_update_md = render_agent_update(
        baseline.context_version,
        current.context_version,
        &current.fingerprint,
        &sections,
    );

    Some(DecisionDeltaPacket {
        packet_id,
        session_id: session_id.to_string(),
        workspace_id: current.workspace_id.clone(),
        from_version: baseline.context_version,
        to_version: current.context_version,
        from_fingerprint: baseline.fingerprint.clone(),
        to_fingerprint: current.fingerprint.clone(),
        sections,
        consent: UpdateConsentState::PendingReview,
        review_summary_md,
        agent_update_md,
        created_at: Utc::now(),
    })
}

struct SessionDecisionState {
    active: DecisionSnapshot,
    pending_target: Option<DecisionSnapshot>,
    pending_packet: Option<DecisionDeltaPacket>,
    deferred_fingerprint: Option<String>,
    history: Vec<AppliedDecisionVersion>,
    last_touched: DateTime<Utc>,
}

/// In-memory tracker for running sessions' workspace decision baselines,
/// owner-reviewed update packets, and per-turn applied version ledger.
#[derive(Default)]
pub struct SessionDecisionTracker {
    sessions: Mutex<HashMap<String, SessionDecisionState>>,
}

impl SessionDecisionTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Capture the launch baseline for `session_id` from `ws` (turn 0).
    pub fn record_launch(&self, session_id: &str, ws: &Workspace) -> DecisionSnapshot {
        let cfg = config::from_settings(&ws.settings);
        self.record_launch_config(session_id, &ws.id, &cfg)
    }

    /// Capture the launch baseline for `session_id` from an explicit config.
    pub fn record_launch_config(
        &self,
        session_id: &str,
        workspace_id: &str,
        cfg: &WorkspaceContextConfig,
    ) -> DecisionSnapshot {
        let snap = DecisionSnapshot::from_config(workspace_id, cfg);
        let now = Utc::now();
        let initial = AppliedDecisionVersion {
            turn_number: 0,
            context_version: snap.context_version,
            fingerprint: snap.fingerprint.clone(),
            packet_id: None,
            approved_by: None,
            applied_at: now,
        };
        let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        if map.len() >= MAX_TRACKED_SESSIONS && !map.contains_key(session_id) {
            if let Some(oldest) = map
                .iter()
                .min_by_key(|(_, st)| st.last_touched)
                .map(|(k, _)| k.clone())
            {
                map.remove(&oldest);
            }
        }
        map.insert(
            session_id.to_string(),
            SessionDecisionState {
                active: snap.clone(),
                pending_target: None,
                pending_packet: None,
                deferred_fingerprint: None,
                history: vec![initial],
                last_touched: now,
            },
        );
        snap
    }

    /// Check whether `ws`'s decisions/rules changed since `session_id`'s active
    /// baseline. Returns a `DecisionDeltaPacket` in `PendingReview` (or the
    /// already-prepared packet for the same target fingerprint). Returns `None`
    /// when unchanged or when this exact target fingerprint was explicitly
    /// deferred by the owner.
    pub fn check_for_update(
        &self,
        session_id: &str,
        ws: &Workspace,
    ) -> Option<DecisionDeltaPacket> {
        let cfg = config::from_settings(&ws.settings);
        self.check_for_update_config(session_id, &ws.id, &cfg)
    }

    pub fn check_for_update_config(
        &self,
        session_id: &str,
        workspace_id: &str,
        cfg: &WorkspaceContextConfig,
    ) -> Option<DecisionDeltaPacket> {
        let current = DecisionSnapshot::from_config(workspace_id, cfg);
        let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let st = map.get_mut(session_id)?;
        st.last_touched = Utc::now();

        if st.active.fingerprint == current.fingerprint {
            st.pending_packet = None;
            st.pending_target = None;
            return None;
        }
        if st.deferred_fingerprint.as_deref() == Some(current.fingerprint.as_str()) {
            return None;
        }
        // Reuse the existing packet only if it targets the exact same fingerprint.
        // If workspace rules changed again after an earlier approval, regenerate
        // a fresh PendingReview packet so unreviewed edits are never smuggled in.
        if let Some(existing) = &st.pending_packet {
            if existing.to_fingerprint == current.fingerprint
                && existing.to_version == current.context_version
            {
                return Some(existing.clone());
            }
        }

        let packet = build_decision_delta(session_id, &st.active, &current)?;
        st.pending_target = Some(current);
        st.pending_packet = Some(packet.clone());
        Some(packet)
    }

    /// Inspect the current pending/approved packet for `session_id`, if any.
    pub fn pending_update(&self, session_id: &str) -> Option<DecisionDeltaPacket> {
        let map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        map.get(session_id)?.pending_packet.clone()
    }

    /// Record explicit owner consent to apply `packet_id` on the session's next
    /// turn.
    pub fn approve_update(
        &self,
        session_id: &str,
        packet_id: &str,
        approved_by: &str,
    ) -> Result<DecisionDeltaPacket, String> {
        let approver = approved_by.trim();
        if approver.is_empty() {
            return Err("approver identity is required".into());
        }
        let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let st = map
            .get_mut(session_id)
            .ok_or_else(|| format!("session '{session_id}' has no tracked decision baseline"))?;
        let pkt = st
            .pending_packet
            .as_mut()
            .filter(|p| p.packet_id == packet_id)
            .ok_or_else(|| format!("pending decision delta '{packet_id}' not found"))?;
        pkt.consent = UpdateConsentState::Approved {
            approved_by: approver.to_string(),
            approved_at: Utc::now(),
            applied_turn: None,
        };
        st.deferred_fingerprint = None;
        st.last_touched = Utc::now();
        Ok(pkt.clone())
    }

    /// Defer/decline `packet_id` so the running session stays on its existing
    /// decision baseline until a future change lands.
    pub fn defer_update(
        &self,
        session_id: &str,
        packet_id: &str,
        deferred_by: &str,
        reason: Option<String>,
    ) -> Result<DecisionDeltaPacket, String> {
        let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let st = map
            .get_mut(session_id)
            .ok_or_else(|| format!("session '{session_id}' has no tracked decision baseline"))?;
        let mut pkt = st
            .pending_packet
            .take()
            .filter(|p| p.packet_id == packet_id)
            .ok_or_else(|| format!("pending decision delta '{packet_id}' not found"))?;
        st.pending_target = None;
        st.deferred_fingerprint = Some(pkt.to_fingerprint.clone());
        pkt.consent = UpdateConsentState::Deferred {
            deferred_by: deferred_by.trim().to_string(),
            deferred_at: Utc::now(),
            reason,
        };
        st.last_touched = Utc::now();
        Ok(pkt)
    }

    /// Consume an **approved** update right before sending `turn_number` to the
    /// running agent. Never returns unapproved (`PendingReview`) updates.
    /// Advances the session's active snapshot and records the version used on
    /// `turn_number` in the audit history.
    pub fn take_approved_update_for_next_turn(
        &self,
        session_id: &str,
        turn_number: u64,
    ) -> Option<AppliedTurnUpdate> {
        let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let st = map.get_mut(session_id)?;
        let approved_by = match &st.pending_packet.as_ref()?.consent {
            UpdateConsentState::Approved { approved_by, .. } => approved_by.clone(),
            _ => return None,
        };
        let mut packet = st.pending_packet.take()?;
        let target = st.pending_target.take()?;
        let now = Utc::now();
        if let UpdateConsentState::Approved {
            ref mut applied_turn,
            ..
        } = packet.consent
        {
            *applied_turn = Some(turn_number);
        }
        st.active = target.clone();
        st.last_touched = now;
        let version_record = AppliedDecisionVersion {
            turn_number,
            context_version: target.context_version,
            fingerprint: target.fingerprint,
            packet_id: Some(packet.packet_id.clone()),
            approved_by: Some(approved_by),
            applied_at: now,
        };
        st.history.push(version_record.clone());
        Some(AppliedTurnUpdate {
            packet,
            version_record,
        })
    }

    /// Full ordered history of decision versions applied to `session_id`
    /// (turn 0 launch baseline + every reviewed mid-session update).
    pub fn version_history(&self, session_id: &str) -> Vec<AppliedDecisionVersion> {
        let map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        map.get(session_id)
            .map(|st| st.history.clone())
            .unwrap_or_default()
    }

    /// The session's currently active decision snapshot.
    pub fn active_snapshot(&self, session_id: &str) -> Option<DecisionSnapshot> {
        let map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        map.get(session_id).map(|st| st.active.clone())
    }

    /// Remove a closed session from memory.
    pub fn forget_session(&self, session_id: &str) {
        let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        map.remove(session_id);
    }

    /// Re-evaluate every tracked session bound to `ws.id` after a workspace
    /// context save so mid-run edits immediately queue reviewable delta packets
    /// (and invalidate any earlier approvals superseded by the new edit).
    pub fn notify_workspace_updated(&self, ws: &Workspace) -> Vec<DecisionDeltaPacket> {
        let cfg = config::from_settings(&ws.settings);
        let session_ids: Vec<String> = {
            let map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            map.iter()
                .filter(|(_, st)| st.active.workspace_id == ws.id)
                .map(|(sid, _)| sid.clone())
                .collect()
        };
        let mut packets = Vec::new();
        for sid in session_ids {
            if let Some(pkt) = self.check_for_update_config(&sid, &ws.id, &cfg) {
                packets.push(pkt);
            }
        }
        packets
    }

    /// Non-mutating phase 1 of turn delivery (OT-07.02): re-checks `ws`'s
    /// latest rules first (invalidating any stale approval if a superseding
    /// edit arrived), and if an approved packet matches the current rules
    /// returns [`TurnDecisionOutcome::Staged`] with `prompt_addon` WITHOUT
    /// advancing `active` or `version_history`. Call
    /// [`Self::commit_turn_delivery`] ONLY after the turn actually succeeds!
    pub fn stage_turn(
        &self,
        session_id: &str,
        ws: &Workspace,
        turn_number: u64,
    ) -> Option<TurnDecisionOutcome> {
        let cfg = config::from_settings(&ws.settings);
        self.stage_turn_config(session_id, &ws.id, &cfg, turn_number)
    }

    pub fn stage_turn_config(
        &self,
        session_id: &str,
        workspace_id: &str,
        cfg: &WorkspaceContextConfig,
        turn_number: u64,
    ) -> Option<TurnDecisionOutcome> {
        match self.check_for_update_config(session_id, workspace_id, cfg) {
            None => {
                let active = self.active_snapshot(session_id)?;
                Some(TurnDecisionOutcome::Unchanged {
                    active_version: active.context_version,
                    active_fingerprint: active.fingerprint,
                })
            }
            Some(pkt) => match pkt.consent {
                UpdateConsentState::Approved { .. } => {
                    let prompt_addon = pkt.agent_update_md.clone();
                    Some(TurnDecisionOutcome::Staged {
                        packet: pkt,
                        prompt_addon,
                        turn_number,
                    })
                }
                UpdateConsentState::PendingReview | UpdateConsentState::Deferred { .. } => {
                    Some(TurnDecisionOutcome::NeedsOwnerConsent { packet: pkt })
                }
            },
        }
    }

    /// Phase 2 of turn delivery (OT-07.02): commit a staged approved packet
    /// into `active` and `version_history` ONLY after the outbound agent turn
    /// was successfully delivered. Refuses to commit if `packet_id` no longer
    /// matches the current approved pending packet (e.g. a superseding edit
    /// landed in-flight).
    pub fn commit_turn_delivery(
        &self,
        session_id: &str,
        packet_id: &str,
        turn_number: u64,
    ) -> Result<AppliedTurnUpdate, String> {
        let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let st = map
            .get_mut(session_id)
            .ok_or_else(|| format!("unknown session '{session_id}'"))?;
        let pending_pkt = st
            .pending_packet
            .as_ref()
            .ok_or_else(|| "no pending decision update to commit".to_string())?;
        if pending_pkt.packet_id != packet_id {
            return Err("staged packet was superseded before delivery committed".to_string());
        }
        let approved_by = match &pending_pkt.consent {
            UpdateConsentState::Approved { approved_by, .. } => approved_by.clone(),
            _ => return Err("decision update has not been approved by owner".to_string()),
        };
        let mut packet = st.pending_packet.take().unwrap();
        let target = st
            .pending_target
            .take()
            .ok_or_else(|| "missing pending target snapshot".to_string())?;
        let now = Utc::now();
        if let UpdateConsentState::Approved {
            ref mut applied_turn,
            ..
        } = packet.consent
        {
            *applied_turn = Some(turn_number);
        }
        st.active = target.clone();
        st.last_touched = now;
        let version_record = AppliedDecisionVersion {
            turn_number,
            context_version: target.context_version,
            fingerprint: target.fingerprint,
            packet_id: Some(packet.packet_id.clone()),
            approved_by: Some(approved_by),
            applied_at: now,
        };
        st.history.push(version_record.clone());
        Ok(AppliedTurnUpdate {
            packet,
            version_record,
        })
    }

    /// Atomically reconcile `ws`'s latest rules right before sending
    /// `turn_number` to `session_id` (OT-07.02):
    /// - Re-checks `ws` against the active baseline first, so any second edit
    ///   after an earlier approval invalidates that approval and returns
    ///   `NeedsOwnerConsent` with a fresh packet.
    /// - If an approved packet matches the current rules, consumes it,
    ///   advances the active snapshot, and records `turn_number` in the
    ///   version ledger.
    /// - If unchanged (or explicitly deferred), returns `Unchanged`.
    pub fn prepare_turn(
        &self,
        session_id: &str,
        ws: &Workspace,
        turn_number: u64,
    ) -> Option<TurnDecisionOutcome> {
        let cfg = config::from_settings(&ws.settings);
        self.prepare_turn_config(session_id, &ws.id, &cfg, turn_number)
    }

    pub fn prepare_turn_config(
        &self,
        session_id: &str,
        workspace_id: &str,
        cfg: &WorkspaceContextConfig,
        turn_number: u64,
    ) -> Option<TurnDecisionOutcome> {
        // Always check latest rules first so a second edit before send
        // invalidates any stale approval!
        match self.check_for_update_config(session_id, workspace_id, cfg) {
            None => {
                let active = self.active_snapshot(session_id)?;
                Some(TurnDecisionOutcome::Unchanged {
                    active_version: active.context_version,
                    active_fingerprint: active.fingerprint,
                })
            }
            Some(pkt) => match pkt.consent {
                UpdateConsentState::Approved { .. } => {
                    let applied =
                        self.take_approved_update_for_next_turn(session_id, turn_number)?;
                    Some(TurnDecisionOutcome::Delivered { update: applied })
                }
                UpdateConsentState::PendingReview | UpdateConsentState::Deferred { .. } => {
                    Some(TurnDecisionOutcome::NeedsOwnerConsent { packet: pkt })
                }
            },
        }
    }
}

fn normalize_block(s: &str) -> String {
    s.replace("\r\n", "\n").trim().to_string()
}

/// Deterministic 128-bit FNV-1a hex fingerprint over exact decision text so
/// edits to any rule line change the fingerprint predictably across runs.
fn compute_fingerprint(
    decisions_md: &str,
    repo_rules_md: &str,
    extra_context_md: &str,
    goal_md: &str,
) -> String {
    let mut h1: u64 = 0xcbf29ce484222325;
    let mut h2: u64 = 0x84222325cbf29ce4;
    for part in [decisions_md, repo_rules_md, extra_context_md, goal_md] {
        for &b in part.as_bytes() {
            h1 ^= b as u64;
            h1 = h1.wrapping_mul(0x100000001b3);
            h2 = h2.wrapping_mul(0x100000001b3);
            h2 ^= (b as u64).rotate_left(3);
        }
        // Field separator byte so boundary shifts cannot collide.
        h1 ^= 0xff;
        h1 = h1.wrapping_mul(0x100000001b3);
        h2 ^= 0xfe;
        h2 = h2.wrapping_mul(0x100000001b3);
    }
    format!("{h1:016x}{h2:016x}")
}

/// Compute concise, readable line-level changes between `before` and `after`.
/// Pairs adjacent removed+added lines into `Modified` entries when they share
/// topical tokens or occupy the same slot, making rule edits immediately clear.
fn diff_lines(before: &str, after: &str) -> Vec<RuleDiffLine> {
    let old_lines: Vec<&str> = before
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let new_lines: Vec<&str> = after
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();

    let old_set: HashSet<&str> = old_lines.iter().copied().collect();
    let new_set: HashSet<&str> = new_lines.iter().copied().collect();

    let mut removed: Vec<&str> = old_lines
        .iter()
        .copied()
        .filter(|l| !new_set.contains(l))
        .collect();
    let added: Vec<&str> = new_lines
        .iter()
        .copied()
        .filter(|l| !old_set.contains(l))
        .collect();

    let mut changes = Vec::new();

    // Pair closely related removed+added lines as Modified (e.g. changing a
    // threshold or target within an existing rule).
    let mut matched_added: Vec<bool> = vec![false; added.len()];
    let mut remaining_removed = Vec::new();
    for rem in removed.drain(..) {
        let best = added
            .iter()
            .enumerate()
            .filter(|(idx, _)| !matched_added[*idx])
            .map(|(idx, add)| (idx, token_jaccard(rem, add)))
            .max_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((idx, _sim)) = best.filter(|(_, sim)| *sim >= 0.35) {
            matched_added[idx] = true;
            changes.push(RuleDiffLine {
                kind: RuleChangeKind::Modified,
                before: Some(rem.to_string()),
                after: Some(added[idx].to_string()),
            });
        } else {
            remaining_removed.push(rem);
        }
    }

    for rem in remaining_removed {
        changes.push(RuleDiffLine {
            kind: RuleChangeKind::Removed,
            before: Some(rem.to_string()),
            after: None,
        });
    }
    for (idx, add) in added.into_iter().enumerate() {
        if !matched_added[idx] {
            changes.push(RuleDiffLine {
                kind: RuleChangeKind::Added,
                before: None,
                after: Some(add.to_string()),
            });
        }
    }

    changes
}

fn token_jaccard(a: &str, b: &str) -> f32 {
    let ta: HashSet<String> = a
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| t.len() >= 2)
        .map(|t| t.to_ascii_lowercase())
        .collect();
    let tb: HashSet<String> = b
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| t.len() >= 2)
        .map(|t| t.to_ascii_lowercase())
        .collect();
    if ta.is_empty() || tb.is_empty() {
        return 0.0;
    }
    let inter = ta.intersection(&tb).count() as f32;
    let union = ta.union(&tb).count() as f32;
    inter / union
}

fn render_review_summary(
    from_ver: i64,
    to_ver: i64,
    from_fp: &str,
    to_fp: &str,
    sections: &[SectionDelta],
) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Workspace decisions changed (v{from_ver} [{}] → v{to_ver} [{}]). \
         Review the delta below and approve to apply on the agent's next turn:",
        &from_fp[..8],
        &to_fp[..8]
    );
    for sec in sections {
        let _ = writeln!(out, "\n### {}", sec.label);
        for ch in &sec.changes {
            match ch.kind {
                RuleChangeKind::Added => {
                    if let Some(after) = &ch.after {
                        let _ = writeln!(out, "+ {after}");
                    }
                }
                RuleChangeKind::Removed => {
                    if let Some(before) = &ch.before {
                        let _ = writeln!(out, "- {before}");
                    }
                }
                RuleChangeKind::Modified => {
                    if let Some(before) = &ch.before {
                        let _ = writeln!(out, "- {before}");
                    }
                    if let Some(after) = &ch.after {
                        let _ = writeln!(out, "+ {after}");
                    }
                }
            }
        }
    }
    out.trim_end().to_string()
}

fn render_agent_update(
    from_ver: i64,
    to_ver: i64,
    to_fp: &str,
    sections: &[SectionDelta],
) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let _ = writeln!(
        out,
        "## Reviewed Workspace Decision Update (v{from_ver} → v{to_ver}, rev {})",
        &to_fp[..8]
    );
    let _ = writeln!(
        out,
        "\nThe workspace owner reviewed and approved the following shared rule changes for this and subsequent turns:"
    );
    for sec in sections {
        let _ = writeln!(out, "\n### {}", sec.label);
        for ch in &sec.changes {
            match ch.kind {
                RuleChangeKind::Added => {
                    if let Some(after) = &ch.after {
                        let _ = writeln!(out, "- Added: {after}");
                    }
                }
                RuleChangeKind::Removed => {
                    if let Some(before) = &ch.before {
                        let _ = writeln!(out, "- Removed: {before}");
                    }
                }
                RuleChangeKind::Modified => {
                    let _ = writeln!(
                        out,
                        "- Changed: `{}` → `{}`",
                        ch.before.as_deref().unwrap_or(""),
                        ch.after.as_deref().unwrap_or("")
                    );
                }
            }
        }
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg_with(version: i64, decisions: &str, repo_rules: &str) -> WorkspaceContextConfig {
        WorkspaceContextConfig {
            context_version: version,
            decisions_md: decisions.into(),
            repo_rules_md: repo_rules.into(),
            ..Default::default()
        }
    }

    #[test]
    fn mid_run_rule_edit_produces_reviewable_delta_requires_consent_and_records_turn_version() {
        let tracker = SessionDecisionTracker::new();
        let v1 = cfg_with(
            1,
            "- Use PostgreSQL 16 for billing.\n- Cache TTL is 60s.",
            "- Run cargo test before merge.",
        );
        let base = tracker.record_launch_config("sess-1", "ws-1", &v1);
        assert_eq!(base.context_version, 1);

        // No change => strict no-op.
        assert!(tracker
            .check_for_update_config("sess-1", "ws-1", &v1)
            .is_none());

        // Mid-run edit: change cache TTL rule and add a new rule.
        let v2 = cfg_with(
            2,
            "- Use PostgreSQL 16 for billing.\n- Cache TTL is 15s.\n- Never publish without manual approval.",
            "- Run cargo test before merge.",
        );
        let packet = tracker
            .check_for_update_config("sess-1", "ws-1", &v2)
            .expect("delta packet expected");
        assert_eq!(packet.from_version, 1);
        assert_eq!(packet.to_version, 2);
        assert!(matches!(packet.consent, UpdateConsentState::PendingReview));
        assert_eq!(packet.sections.len(), 1);
        assert_eq!(packet.sections[0].field, "decisions_md");
        assert!(packet.sections[0]
            .changes
            .iter()
            .any(|c| c.kind == RuleChangeKind::Modified));
        assert!(packet.sections[0]
            .changes
            .iter()
            .any(|c| c.kind == RuleChangeKind::Added));
        assert!(packet.review_summary_md.contains("v1"));
        assert!(packet.review_summary_md.contains("v2"));

        // Unapproved update MUST NOT be applied to the next turn.
        assert!(tracker
            .take_approved_update_for_next_turn("sess-1", 2)
            .is_none());

        // Owner approves the delta packet.
        let approved = tracker
            .approve_update("sess-1", &packet.packet_id, "alice")
            .expect("approval should succeed");
        assert!(matches!(
            approved.consent,
            UpdateConsentState::Approved { ref approved_by, .. } if approved_by == "alice"
        ));

        // Next turn (turn 3) consumes the approved update and records the version used.
        let applied = tracker
            .take_approved_update_for_next_turn("sess-1", 3)
            .expect("approved update should apply on turn 3");
        assert_eq!(applied.version_record.turn_number, 3);
        assert_eq!(applied.version_record.context_version, 2);
        assert_eq!(applied.version_record.approved_by.as_deref(), Some("alice"));
        assert!(applied.packet.agent_update_md.contains("v1 → v2"));
        assert!(applied
            .packet
            .agent_update_md
            .contains("Never publish without manual approval."));

        // Active snapshot is now v2, history records turn 0 (v1) and turn 3 (v2).
        let active = tracker.active_snapshot("sess-1").unwrap();
        assert_eq!(active.context_version, 2);
        let hist = tracker.version_history("sess-1");
        assert_eq!(hist.len(), 2);
        assert_eq!(hist[0].turn_number, 0);
        assert_eq!(hist[0].context_version, 1);
        assert_eq!(hist[1].turn_number, 3);
        assert_eq!(hist[1].context_version, 2);
    }

    #[test]
    fn newer_edit_invalidates_prior_approval_until_rereviewed() {
        let tracker = SessionDecisionTracker::new();
        let v1 = cfg_with(1, "- Rule A", "");
        tracker.record_launch_config("sess-2", "ws-1", &v1);

        let v2 = cfg_with(2, "- Rule A\n- Rule B", "");
        let pkt2 = tracker
            .check_for_update_config("sess-2", "ws-1", &v2)
            .unwrap();
        tracker
            .approve_update("sess-2", &pkt2.packet_id, "alice")
            .unwrap();

        // Another edit lands before the next turn executes => requires fresh review!
        let v3 = cfg_with(3, "- Rule A\n- Rule B\n- Rule C", "");
        let pkt3 = tracker
            .check_for_update_config("sess-2", "ws-1", &v3)
            .unwrap();
        assert_eq!(pkt3.to_version, 3);
        assert!(matches!(pkt3.consent, UpdateConsentState::PendingReview));
        assert!(tracker
            .take_approved_update_for_next_turn("sess-2", 1)
            .is_none());
    }

    #[test]
    fn deferred_update_stays_quiet_until_workspace_changes_again() {
        let tracker = SessionDecisionTracker::new();
        let v1 = cfg_with(1, "- Old rule", "");
        tracker.record_launch_config("sess-3", "ws-1", &v1);

        let v2 = cfg_with(2, "- New rule", "");
        let pkt2 = tracker
            .check_for_update_config("sess-3", "ws-1", &v2)
            .unwrap();
        let deferred = tracker
            .defer_update(
                "sess-3",
                &pkt2.packet_id,
                "bob",
                Some("finish current refactor first".into()),
            )
            .unwrap();
        assert!(matches!(
            deferred.consent,
            UpdateConsentState::Deferred { .. }
        ));
        // Same v2 does not re-trigger.
        assert!(tracker
            .check_for_update_config("sess-3", "ws-1", &v2)
            .is_none());
        // A later v3 triggers a fresh review.
        let v3 = cfg_with(3, "- Newer rule", "");
        assert!(tracker
            .check_for_update_config("sess-3", "ws-1", &v3)
            .is_some());
    }

    #[test]
    fn ot_07_02_two_phase_stage_and_commit_only_records_history_after_successful_send() {
        let tracker = SessionDecisionTracker::new();
        let v1 = cfg_with(1, "- Use REST v1", "");
        tracker.record_launch_config("sess-2p", "ws-1", &v1);
        assert_eq!(tracker.version_history("sess-2p").len(), 1);

        let v2 = cfg_with(2, "- Use REST v2", "");
        let pkt2 = tracker
            .check_for_update_config("sess-2p", "ws-1", &v2)
            .unwrap();
        tracker
            .approve_update("sess-2p", &pkt2.packet_id, "alice")
            .unwrap();

        // Phase 1: Stage for turn 1 — MUST NOT advance version_history yet!
        let staged = tracker
            .stage_turn_config("sess-2p", "ws-1", &v2, 1)
            .unwrap();
        let (packet_id, prompt_addon) = match staged {
            TurnDecisionOutcome::Staged {
                packet,
                prompt_addon,
                turn_number,
            } => {
                assert_eq!(turn_number, 1);
                (packet.packet_id, prompt_addon)
            }
            other => panic!("expected Staged, got {other:?}"),
        };
        assert!(prompt_addon.contains("Use REST v2"));
        assert_eq!(
            tracker.version_history("sess-2p").len(),
            1,
            "staging without successful delivery must NOT advance history"
        );
        assert_eq!(
            tracker.active_snapshot("sess-2p").unwrap().context_version,
            1
        );

        // Simulate failed turn send: history stays at 1, packet stays staged for retry.
        let staged_retry = tracker
            .stage_turn_config("sess-2p", "ws-1", &v2, 1)
            .unwrap();
        assert!(matches!(staged_retry, TurnDecisionOutcome::Staged { .. }));
        assert_eq!(tracker.version_history("sess-2p").len(), 1);

        // Phase 2: Turn send succeeds -> commit_turn_delivery advances history!
        let committed = tracker
            .commit_turn_delivery("sess-2p", &packet_id, 1)
            .unwrap();
        assert_eq!(committed.version_record.context_version, 2);
        assert_eq!(committed.version_record.turn_number, 1);
        assert_eq!(tracker.version_history("sess-2p").len(), 2);
        assert_eq!(
            tracker.active_snapshot("sess-2p").unwrap().context_version,
            2
        );
    }
}
