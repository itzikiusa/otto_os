//! Bounded transfer-budget triage packing for weak/mobile networks (OT-36.03).
//!
//! On throttled mobile links, Otto prioritizes pending decisions and their
//! required evidence within a 250 KB transfer budget BEFORE loading older
//! history or full diffs/logs. Users see exact transferred bytes and can
//! explicitly opt in to "Load full details".

use serde::{Deserialize, Serialize};

/// Default weak-network triage transfer cap: 250 KB (250,000 bytes).
pub const DEFAULT_TRIAGE_BUDGET_BYTES: usize = 250_000;
/// Minimum configurable triage budget (16 KB).
pub const MIN_TRIAGE_BUDGET_BYTES: usize = 16_384;
/// Maximum configurable triage budget (2 MB).
pub const MAX_TRIAGE_BUDGET_BYTES: usize = 2_000_000;
/// Compact mode per-diff excerpt cap (32 KB).
pub const COMPACT_DIFF_MAX_BYTES: usize = 32_768;
/// Compact mode per-log excerpt cap (24 KB).
pub const COMPACT_LOG_MAX_BYTES: usize = 24_576;
/// Compact mode list item cap.
pub const COMPACT_LIST_MAX_ITEMS: usize = 12;

/// Response header naming the exact payload byte size.
pub const HEADER_TRANSFER_BYTES: &str = "x-otto-transfer-bytes";
/// Response header naming the enforced transfer budget.
pub const HEADER_BUDGET_BYTES: &str = "x-otto-budget-bytes";
/// Response header naming the triage mode (`compact` | `full`).
pub const HEADER_TRIAGE_MODE: &str = "x-otto-triage-mode";
/// Response header naming bytes deferred behind "Load full details".
pub const HEADER_DEFERRED_BYTES: &str = "x-otto-deferred-bytes";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TriageMode {
    #[default]
    Compact,
    Full,
}

impl TriageMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::Full => "full",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "compact" => Some(Self::Compact),
            "full" => Some(Self::Full),
            _ => None,
        }
    }
}

/// One piece of required evidence attached to a pending decision (diff, log, summary).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriageEvidenceItem {
    pub kind: String,
    pub title: String,
    pub summary: String,
    pub excerpt: String,
    pub byte_len: usize,
    pub full_bytes: usize,
    pub truncated: bool,
}

/// A pending question / approval decision prioritized for mobile triage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriageDecision {
    pub id: String,
    pub title: String,
    pub prompt: String,
    pub machine_id: String,
    pub workspace_id: String,
    pub entity_kind: String,
    pub entity_id: String,
    pub revision: String,
    #[serde(default)]
    pub required_evidence: Vec<TriageEvidenceItem>,
    /// Server-formatted mobile notification preview respecting the owner's
    /// prompt-redaction policy (OT-36.21).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notification_preview: Option<crate::mobile_ops::FormattedNotificationPreview>,
}

/// An older history entry that must never displace pending decisions/evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriageHistoryItem {
    pub id: String,
    pub summary: String,
    #[serde(default)]
    pub body: String,
}

/// Bounded triage response with exact transfer-budget accounting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriageBundle {
    pub mode: TriageMode,
    pub budget_bytes: usize,
    pub transferred_bytes: usize,
    pub remaining_budget_bytes: usize,
    pub decisions: Vec<TriageDecision>,
    pub history: Vec<TriageHistoryItem>,
    pub deferred_decisions_count: usize,
    pub deferred_history_count: usize,
    pub deferred_bytes: usize,
    pub can_load_full_details: bool,
    #[serde(default)]
    pub hide_prompt_text: bool,
}

/// Clamp a requested budget into `[MIN_TRIAGE_BUDGET_BYTES, MAX_TRIAGE_BUDGET_BYTES]`.
pub fn clamp_budget(requested: Option<usize>) -> usize {
    requested
        .unwrap_or(DEFAULT_TRIAGE_BUDGET_BYTES)
        .clamp(MIN_TRIAGE_BUDGET_BYTES, MAX_TRIAGE_BUDGET_BYTES)
}

/// Trim `input` to at most `max_bytes` UTF-8 bytes without splitting a character.
pub fn trim_utf8_bytes(input: &str, max_bytes: usize) -> (String, bool) {
    if input.len() <= max_bytes {
        return (input.to_string(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    (input[..end].to_string(), true)
}

fn compact_cap_for_kind(kind: &str) -> usize {
    match kind.trim().to_ascii_lowercase().as_str() {
        "diff" | "patch" => COMPACT_DIFF_MAX_BYTES,
        "log" | "logs" | "terminal" => COMPACT_LOG_MAX_BYTES,
        _ => COMPACT_LOG_MAX_BYTES,
    }
}

fn serialized_len<T: Serialize>(v: &T) -> usize {
    serde_json::to_vec(v).map(|b| b.len()).unwrap_or(0)
}

fn trim_field_in_place(field: &mut String, max_bytes: usize, deferred: &mut usize) -> bool {
    if field.len() <= max_bytes {
        return false;
    }
    let orig_len = field.len();
    let (trimmed, did_trim) = trim_utf8_bytes(field, max_bytes);
    if did_trim {
        *deferred = deferred.saturating_add(orig_len.saturating_sub(trimmed.len()));
        *field = trimmed;
    }
    did_trim
}

fn bound_decision_metadata(
    d: &mut TriageDecision,
    title_cap: usize,
    prompt_cap: usize,
    ident_cap: usize,
    ev_title_cap: usize,
    ev_summary_cap: usize,
    deferred: &mut usize,
) -> bool {
    let mut truncated = false;
    truncated |= trim_field_in_place(&mut d.id, ident_cap, deferred);
    truncated |= trim_field_in_place(&mut d.title, title_cap, deferred);
    truncated |= trim_field_in_place(&mut d.prompt, prompt_cap, deferred);
    truncated |= trim_field_in_place(&mut d.machine_id, ident_cap, deferred);
    truncated |= trim_field_in_place(&mut d.workspace_id, ident_cap, deferred);
    truncated |= trim_field_in_place(&mut d.entity_kind, 64.min(ident_cap), deferred);
    truncated |= trim_field_in_place(&mut d.entity_id, ident_cap, deferred);
    truncated |= trim_field_in_place(&mut d.revision, ident_cap, deferred);
    for ev in &mut d.required_evidence {
        truncated |= trim_field_in_place(&mut ev.kind, 32, deferred);
        truncated |= trim_field_in_place(&mut ev.title, ev_title_cap, deferred);
        truncated |= trim_field_in_place(&mut ev.summary, ev_summary_cap, deferred);
    }
    truncated
}

/// Pack pending decisions, required evidence, and older history under `budget_bytes`.
///
/// Priority order:
/// 1. Pending decisions and their required evidence (trimmed to compact excerpt caps in
///    `TriageMode::Compact` so every pending decision & required evidence arrives first).
/// 2. Older history — deferred completely in `Compact` mode when `include_history` is
///    false, and never allowed to push the serialized bundle over `budget_bytes`.
///
/// In `TriageMode::Compact`, the serialized JSON byte size is strictly enforced
/// `<= budget_bytes` including all metadata fields and after any fallback.
pub fn pack_triage_bundle(
    decisions: Vec<TriageDecision>,
    history: Vec<TriageHistoryItem>,
    budget_bytes: Option<usize>,
    mode: TriageMode,
    include_history: bool,
) -> TriageBundle {
    let budget = clamp_budget(budget_bytes);
    let mut deferred_bytes: usize = 0;
    let mut deferred_decisions_count: usize = 0;
    let mut deferred_history_count: usize = 0;
    let mut any_truncated = false;

    let mut out = TriageBundle {
        mode,
        budget_bytes: budget,
        transferred_bytes: 0,
        remaining_budget_bytes: budget,
        decisions: Vec::new(),
        history: Vec::new(),
        deferred_decisions_count: 0,
        deferred_history_count: 0,
        deferred_bytes: 0,
        can_load_full_details: false,
        hide_prompt_text: false,
    };

    // Reserve a small slack for the final accounting numbers themselves.
    const ENVELOPE_SLACK: usize = 128;

    // 1. Pack pending decisions + required evidence first.
    let decision_cap = match mode {
        TriageMode::Compact => COMPACT_LIST_MAX_ITEMS,
        TriageMode::Full => usize::MAX,
    };

    for (idx, mut d) in decisions.into_iter().enumerate() {
        if idx >= decision_cap {
            deferred_decisions_count += 1;
            deferred_bytes = deferred_bytes.saturating_add(serialized_len(&d));
            continue;
        }
        if mode == TriageMode::Compact {
            // Bound metadata first so oversized titles/prompts/IDs can never blow budget.
            if bound_decision_metadata(&mut d, 512, 4096, 128, 256, 512, &mut deferred_bytes) {
                any_truncated = true;
            }
            let current_used = serialized_len(&out);
            let avail_for_decision = budget.saturating_sub(current_used + ENVELOPE_SLACK);
            let ev_count = d.required_evidence.len().max(1);
            // Share available budget across evidence items while respecting per-kind caps.
            let fair_share = avail_for_decision.saturating_sub(512) / ev_count;
            for ev in &mut d.required_evidence {
                let raw_full = ev.full_bytes.max(ev.excerpt.len());
                ev.full_bytes = raw_full;
                let cap = compact_cap_for_kind(&ev.kind).min(fair_share.max(1024));
                let (trimmed, did_trim) = trim_utf8_bytes(&ev.excerpt, cap);
                if did_trim {
                    deferred_bytes =
                        deferred_bytes.saturating_add(raw_full.saturating_sub(trimmed.len()));
                    ev.excerpt = trimmed;
                    ev.truncated = true;
                    any_truncated = true;
                }
                ev.byte_len = ev.excerpt.len();
            }
        } else {
            for ev in &mut d.required_evidence {
                ev.full_bytes = ev.full_bytes.max(ev.excerpt.len());
                ev.byte_len = ev.excerpt.len();
            }
        }

        out.decisions.push(d);
        if mode == TriageMode::Compact && serialized_len(&out) + ENVELOPE_SLACK > budget {
            if let Some(p) = out.decisions.pop() {
                // If this is the very first pending decision, shrink its metadata &
                // evidence excerpts aggressively AND verify the final serialized size
                // fits within `budget` before accepting it.
                if out.decisions.is_empty() {
                    let mut slim = p;
                    if bound_decision_metadata(
                        &mut slim,
                        256,
                        512,
                        128,
                        128,
                        256,
                        &mut deferred_bytes,
                    ) {
                        any_truncated = true;
                    }
                    for ev in &mut slim.required_evidence {
                        let (t, did) = trim_utf8_bytes(&ev.excerpt, 512);
                        if did {
                            deferred_bytes = deferred_bytes
                                .saturating_add(ev.full_bytes.saturating_sub(t.len()));
                            ev.excerpt = t;
                            ev.byte_len = ev.excerpt.len();
                            ev.truncated = true;
                            any_truncated = true;
                        }
                    }
                    out.decisions.push(slim);
                    // Drop trailing evidence items if the first decision still overflows budget.
                    while serialized_len(&out) + ENVELOPE_SLACK > budget {
                        let popped_ev = out
                            .decisions
                            .first_mut()
                            .and_then(|first| first.required_evidence.pop());
                        if let Some(ev) = popped_ev {
                            deferred_bytes = deferred_bytes
                                .saturating_add(serialized_len(&ev).max(ev.full_bytes));
                            any_truncated = true;
                        } else {
                            break;
                        }
                    }
                    // Final fallback check: if even an evidence-free first decision
                    // exceeds `budget`, defer it rather than violating the hard cap.
                    if serialized_len(&out) + ENVELOPE_SLACK > budget {
                        if let Some(over) = out.decisions.pop() {
                            deferred_decisions_count += 1;
                            deferred_bytes = deferred_bytes.saturating_add(serialized_len(&over));
                            any_truncated = true;
                        }
                    }
                } else {
                    deferred_decisions_count += 1;
                    deferred_bytes = deferred_bytes.saturating_add(serialized_len(&p));
                }
            }
        }
    }

    // 2. Older history: deferred in compact mode unless explicitly requested AND within budget.
    for h in history {
        if mode == TriageMode::Compact && !include_history {
            deferred_history_count += 1;
            deferred_bytes = deferred_bytes.saturating_add(serialized_len(&h));
            continue;
        }
        let h_size = serialized_len(&h);
        if mode == TriageMode::Compact
            && (out.history.len() >= COMPACT_LIST_MAX_ITEMS
                || serialized_len(&out) + h_size + ENVELOPE_SLACK > budget)
        {
            deferred_history_count += 1;
            deferred_bytes = deferred_bytes.saturating_add(h_size);
            continue;
        }
        out.history.push(h);
    }

    out.deferred_decisions_count = deferred_decisions_count;
    out.deferred_history_count = deferred_history_count;
    out.deferred_bytes = deferred_bytes;
    out.can_load_full_details =
        any_truncated || deferred_decisions_count > 0 || deferred_history_count > 0;

    // Two-pass exact serialized byte calculation with hard compact-mode guard.
    loop {
        let sz1 = serialized_len(&out);
        out.transferred_bytes = sz1;
        out.remaining_budget_bytes = budget.saturating_sub(sz1);
        let sz2 = serialized_len(&out);
        out.transferred_bytes = sz2;
        out.remaining_budget_bytes = budget.saturating_sub(sz2);
        if mode != TriageMode::Compact || sz2 <= budget {
            break;
        }
        if let Some(h) = out.history.pop() {
            out.deferred_history_count += 1;
            out.deferred_bytes = out.deferred_bytes.saturating_add(serialized_len(&h));
            out.can_load_full_details = true;
        } else if let Some(d) = out.decisions.pop() {
            out.deferred_decisions_count += 1;
            out.deferred_bytes = out.deferred_bytes.saturating_add(serialized_len(&d));
            out.can_load_full_details = true;
        } else {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn huge_decision() -> TriageDecision {
        let huge_diff = "+added line for migration\n".repeat(40_000); // ~1 MB
        let huge_log = "2026-12-20 INFO running test step\n".repeat(20_000); // ~680 KB
        TriageDecision {
            id: "dec-1".into(),
            title: "Approve schema migration".into(),
            prompt: "Apply 0209_add_indexes.sql to staging?".into(),
            machine_id: "mac-studio-01".into(),
            workspace_id: "ws-payments".into(),
            entity_kind: "approval".into(),
            entity_id: "req-99".into(),
            revision: "rev-7".into(),
            required_evidence: vec![
                TriageEvidenceItem {
                    kind: "diff".into(),
                    title: "0209_add_indexes.sql".into(),
                    summary: "Adds 2 composite indexes".into(),
                    byte_len: huge_diff.len(),
                    full_bytes: huge_diff.len(),
                    excerpt: huge_diff,
                    truncated: false,
                },
                TriageEvidenceItem {
                    kind: "log".into(),
                    title: "Dry-run output".into(),
                    summary: "Dry-run succeeded in 410ms".into(),
                    byte_len: huge_log.len(),
                    full_bytes: huge_log.len(),
                    excerpt: huge_log,
                    truncated: false,
                },
            ],
            notification_preview: None,
        }
    }

    fn older_history(count: usize) -> Vec<TriageHistoryItem> {
        (0..count)
            .map(|i| TriageHistoryItem {
                id: format!("hist-{i}"),
                summary: format!("Older turn {i}"),
                body: "x".repeat(4096),
            })
            .collect()
    }

    #[test]
    fn compact_triage_shows_pending_decision_and_required_evidence_within_250kb_before_history() {
        let bundle = pack_triage_bundle(
            vec![huge_decision()],
            older_history(80),
            Some(DEFAULT_TRIAGE_BUDGET_BYTES),
            TriageMode::Compact,
            false,
        );
        let wire_bytes = serde_json::to_vec(&bundle).unwrap().len();
        assert!(
            wire_bytes <= DEFAULT_TRIAGE_BUDGET_BYTES,
            "wire_bytes={wire_bytes} exceeded 250KB cap"
        );
        assert_eq!(bundle.transferred_bytes, wire_bytes);
        assert_eq!(bundle.decisions.len(), 1);
        assert_eq!(bundle.decisions[0].required_evidence.len(), 2);
        assert!(bundle.decisions[0].required_evidence[0].truncated);
        assert!(bundle.decisions[0].required_evidence[0].full_bytes > 500_000);
        assert!(bundle.history.is_empty());
        assert_eq!(bundle.deferred_history_count, 80);
        assert!(bundle.deferred_bytes > 1_000_000);
        assert!(bundle.can_load_full_details);
    }

    #[test]
    fn explicit_full_mode_loads_full_details_and_history() {
        let bundle = pack_triage_bundle(
            vec![huge_decision()],
            older_history(5),
            None,
            TriageMode::Full,
            true,
        );
        assert_eq!(bundle.mode, TriageMode::Full);
        assert_eq!(bundle.decisions.len(), 1);
        assert!(!bundle.decisions[0].required_evidence[0].truncated);
        assert_eq!(bundle.history.len(), 5);
        assert_eq!(bundle.deferred_history_count, 0);
        assert!(!bundle.can_load_full_details);
    }

    #[test]
    fn trim_utf8_bytes_never_splits_multibyte_characters() {
        let hebrew = "שלום עולם 🚀 בדיקה";
        for cap in 0..=hebrew.len() {
            let (out, _) = trim_utf8_bytes(hebrew, cap);
            assert!(out.len() <= cap);
            assert!(hebrew.starts_with(&out));
        }
    }

    #[test]
    fn oversized_first_decision_metadata_with_empty_evidence_is_strictly_bounded() {
        let giant_title = "A".repeat(250_001);
        let giant_decision = TriageDecision {
            id: "dec-giant".into(),
            title: giant_title,
            prompt: "P".repeat(25_000),
            machine_id: "mac-studio-01".into(),
            workspace_id: "ws-payments".into(),
            entity_kind: "approval".into(),
            entity_id: "req-giant".into(),
            revision: "rev-1".into(),
            required_evidence: vec![],
            notification_preview: None,
        };
        let bundle = pack_triage_bundle(
            vec![giant_decision],
            vec![],
            Some(DEFAULT_TRIAGE_BUDGET_BYTES),
            TriageMode::Compact,
            false,
        );
        let wire_bytes = serde_json::to_vec(&bundle).unwrap().len();
        assert!(
            wire_bytes <= DEFAULT_TRIAGE_BUDGET_BYTES,
            "wire_bytes={wire_bytes} exceeded 250KB cap"
        );
        assert_eq!(bundle.transferred_bytes, wire_bytes);
        assert_eq!(bundle.decisions.len(), 1);
        assert!(bundle.decisions[0].title.len() <= 512);
        assert!(bundle.can_load_full_details);
        assert!(bundle.deferred_bytes >= 249_000);
    }

    #[test]
    fn compact_bundle_enforces_minimum_budget_even_with_many_evidence_items() {
        let many_evidence: Vec<TriageEvidenceItem> = (0..120)
            .map(|i| TriageEvidenceItem {
                kind: "diff".into(),
                title: format!("file-{i:03}.rs: {}", "T".repeat(400)),
                summary: "S".repeat(600),
                excerpt: "E".repeat(800),
                byte_len: 800,
                full_bytes: 800,
                truncated: false,
            })
            .collect();
        let dec = TriageDecision {
            id: "dec-many".into(),
            title: "Huge evidence decision".into(),
            prompt: "Review all files".into(),
            machine_id: "mac-1".into(),
            workspace_id: "ws-1".into(),
            entity_kind: "approval".into(),
            entity_id: "req-many".into(),
            revision: "rev-2".into(),
            required_evidence: many_evidence,
            notification_preview: None,
        };
        let bundle = pack_triage_bundle(
            vec![dec],
            vec![],
            Some(MIN_TRIAGE_BUDGET_BYTES),
            TriageMode::Compact,
            false,
        );
        let wire_bytes = serde_json::to_vec(&bundle).unwrap().len();
        assert!(
            wire_bytes <= MIN_TRIAGE_BUDGET_BYTES,
            "wire_bytes={wire_bytes} exceeded min budget {MIN_TRIAGE_BUDGET_BYTES}"
        );
        assert_eq!(bundle.transferred_bytes, wire_bytes);
        assert!(bundle.can_load_full_details);
    }
}
