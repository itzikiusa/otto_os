//! Local reliability & performance diagnostics helpers (OT-38.21, OT-38.22,
//! OT-38.23, OT-38.24, OT-38.27, OT-38.28):
//! - Restored-session reconnect timing summary
//! - Long-lived view memory growth tracking
//! - Pre/post upgrade interaction latency comparison
//! - Local diagnostic summary with component health, last successful contact,
//!   and an explicit redaction preview
//! - Separate reporting of local state write wait vs query execution time

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub use crate::resource::{
    classify_child_agent_process, compute_cpu_workload_split, CpuWorkloadSplit,
};

// ============================================================================
// OT-38.21: Report time spent reconnecting restored sessions
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionReconnectSample {
    pub session_id: String,
    pub reconnect_ms: u64,
    pub replay_frames: u64,
    pub required_snapshot: bool,
    pub reconnected_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionReconnectSummary {
    pub session_count: usize,
    pub total_reconnect_ms: u64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub max_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slowest_session_id: Option<String>,
    pub snapshot_resync_count: usize,
    pub sessions: Vec<SessionReconnectSample>,
}

pub fn summarize_session_reconnects(samples: &[SessionReconnectSample]) -> SessionReconnectSummary {
    let mut durations: Vec<f64> = samples.iter().map(|s| s.reconnect_ms as f64).collect();
    durations.sort_by(f64::total_cmp);
    let total_reconnect_ms: u64 = samples
        .iter()
        .fold(0u64, |acc, s| acc.saturating_add(s.reconnect_ms));
    let slowest = samples.iter().max_by_key(|s| s.reconnect_ms);
    let snapshot_resync_count = samples.iter().filter(|s| s.required_snapshot).count();

    SessionReconnectSummary {
        session_count: samples.len(),
        total_reconnect_ms,
        p50_ms: percentile(&durations, 0.50),
        p95_ms: percentile(&durations, 0.95),
        max_ms: slowest.map(|s| s.reconnect_ms).unwrap_or(0),
        slowest_session_id: slowest.map(|s| s.session_id.clone()),
        snapshot_resync_count,
        sessions: samples.to_vec(),
    }
}

// ============================================================================
// OT-38.23: Show memory growth per long-lived view during diagnostics
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ViewMemorySample {
    pub view_id: String,
    pub route: String,
    pub timestamp_secs: i64,
    pub rss_mb: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ViewMemoryGrowth {
    pub view_id: String,
    pub route: String,
    pub baseline_mb: f64,
    pub current_mb: f64,
    pub delta_mb: f64,
    pub growth_mb_per_hour: f64,
    pub sample_count: usize,
    pub duration_secs: i64,
    pub flagged_growth: bool,
}

/// Analyze memory growth per long-lived view across diagnostic samples
/// (OT-38.23). Flags views that grew by >= 32 MB and >= 15 MB/hr.
pub fn analyze_view_memory_growth(samples: &[ViewMemorySample]) -> Vec<ViewMemoryGrowth> {
    let mut by_view: BTreeMap<&str, Vec<&ViewMemorySample>> = BTreeMap::new();
    for s in samples {
        by_view.entry(s.view_id.as_str()).or_default().push(s);
    }

    let mut out = Vec::with_capacity(by_view.len());
    for (view_id, mut list) in by_view {
        list.sort_by_key(|s| s.timestamp_secs);
        let first = list[0];
        let last = list[list.len() - 1];
        let duration_secs = (last.timestamp_secs - first.timestamp_secs).max(0);
        let delta_mb = last.rss_mb - first.rss_mb;
        let growth_mb_per_hour = if duration_secs > 0 {
            delta_mb * 3600.0 / duration_secs as f64
        } else {
            0.0
        };
        let flagged_growth = delta_mb >= 32.0 && growth_mb_per_hour >= 15.0;
        out.push(ViewMemoryGrowth {
            view_id: view_id.to_string(),
            route: last.route.clone(),
            baseline_mb: first.rss_mb,
            current_mb: last.rss_mb,
            delta_mb,
            growth_mb_per_hour,
            sample_count: list.len(),
            duration_secs,
            flagged_growth,
        });
    }
    out.sort_by(|a, b| b.delta_mb.total_cmp(&a.delta_mb));
    out
}

// ============================================================================
// OT-38.24: Compare interaction latency before and after an upgrade
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VersionOperationLatency {
    pub operation: String,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub samples: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OperationLatencyDelta {
    pub operation: String,
    pub before_p50_ms: f64,
    pub after_p50_ms: f64,
    pub delta_p50_ms: f64,
    pub before_p95_ms: f64,
    pub after_p95_ms: f64,
    pub delta_p95_ms: f64,
    pub pct_change_p95: f64,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpgradeLatencyComparison {
    pub before_version: String,
    pub after_version: String,
    pub verdict: String,
    pub regressed_count: usize,
    pub improved_count: usize,
    pub operations: Vec<OperationLatencyDelta>,
}

/// Compare interaction p50/p95 latencies across matched operations before and
/// after an upgrade (OT-38.24). An operation is flagged `regressed` when p95
/// increases by >= 15% AND >= 10 ms, or `improved` when p95 drops by >= 15%
/// AND >= 10 ms.
pub fn compare_upgrade_latency(
    before_version: &str,
    before_ops: &[VersionOperationLatency],
    after_version: &str,
    after_ops: &[VersionOperationLatency],
) -> UpgradeLatencyComparison {
    let before_map: BTreeMap<&str, &VersionOperationLatency> = before_ops
        .iter()
        .map(|o| (o.operation.as_str(), o))
        .collect();
    let mut deltas = Vec::new();
    let mut regressed_count = 0usize;
    let mut improved_count = 0usize;

    for after in after_ops {
        let Some(before) = before_map.get(after.operation.as_str()) else {
            continue;
        };
        let delta_p50_ms = after.p50_ms - before.p50_ms;
        let delta_p95_ms = after.p95_ms - before.p95_ms;
        let pct_change_p95 = if before.p95_ms > 0.0 {
            (delta_p95_ms / before.p95_ms) * 100.0
        } else {
            0.0
        };
        let status = if delta_p95_ms >= 10.0 && pct_change_p95 >= 15.0 {
            regressed_count += 1;
            "regressed"
        } else if delta_p95_ms <= -10.0 && pct_change_p95 <= -15.0 {
            improved_count += 1;
            "improved"
        } else {
            "neutral"
        };
        deltas.push(OperationLatencyDelta {
            operation: after.operation.clone(),
            before_p50_ms: before.p50_ms,
            after_p50_ms: after.p50_ms,
            delta_p50_ms,
            before_p95_ms: before.p95_ms,
            after_p95_ms: after.p95_ms,
            delta_p95_ms,
            pct_change_p95,
            status: status.to_string(),
        });
    }

    deltas.sort_by(|a, b| b.delta_p95_ms.total_cmp(&a.delta_p95_ms));
    let verdict = if regressed_count > 0 {
        "regressed"
    } else if improved_count > 0 {
        "improved"
    } else {
        "neutral"
    };

    UpgradeLatencyComparison {
        before_version: before_version.to_string(),
        after_version: after_version.to_string(),
        verdict: verdict.to_string(),
        regressed_count,
        improved_count,
        operations: deltas,
    }
}

// ============================================================================
// OT-38.27: Local diagnostic summary with component health, last successful
// contact, and an explicit redaction preview
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComponentStatus {
    Healthy,
    Degraded,
    Offline,
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentHealthEntry {
    pub component: String,
    pub status: ComponentStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_successful_contact_at: Option<i64>,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactionSample {
    pub field: String,
    pub rule: String,
    pub before_masked: String,
    pub after: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactionPreview {
    pub total_redactions: usize,
    pub counts_by_rule: BTreeMap<String, usize>,
    pub samples: Vec<RedactionSample>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalDiagnosticSummary {
    pub generated_at: i64,
    pub app_version: String,
    pub daemon_version: Option<String>,
    pub components: Vec<ComponentHealthEntry>,
    pub redaction_preview: RedactionPreview,
}

/// Redact secrets, user paths, emails, URLs, and inline document excerpts,
/// returning `(redacted_text, rule_hits)`.
pub fn redact_diagnostic_string(raw: &str) -> (String, Vec<(&'static str, String)>) {
    let mut hits = Vec::new();
    let mut words = Vec::new();
    for token in raw.split_whitespace() {
        let lower = token.to_ascii_lowercase();
        if lower.starts_with("bearer")
            || lower.starts_with("sk-")
            || lower.starts_with("ghp_")
            || lower.starts_with("xoxb-")
            || lower.contains("token=")
            || lower.contains("secret=")
            || lower.contains("password=")
        {
            hits.push(("secret", mask_preview(token)));
            words.push("[redacted-secret]".to_string());
        } else if token.starts_with("/Users/")
            || token.starts_with("/home/")
            || token.starts_with("~/")
            || token.contains("/Users/")
        {
            hits.push(("path", mask_preview(token)));
            words.push("[redacted-path]".to_string());
        } else if token.contains('@') && token.contains('.') {
            hits.push(("email", mask_preview(token)));
            words.push("[redacted-email]".to_string());
        } else if lower.starts_with("http://") || lower.starts_with("https://") {
            hits.push(("url", mask_preview(token)));
            words.push("[redacted-url]".to_string());
        } else {
            words.push(token.to_string());
        }
    }
    (words.join(" "), hits)
}

fn mask_preview(token: &str) -> String {
    let chars: Vec<char> = token.chars().collect();
    if chars.len() <= 6 {
        return "***".into();
    }
    let head: String = chars.iter().take(4).collect();
    let tail: String = chars.iter().skip(chars.len().saturating_sub(3)).collect();
    format!("{head}…{tail}")
}

/// Build a sanitized local diagnostic summary containing every component's
/// health, last successful contact timestamp, and an explicit redaction
/// preview (OT-38.27).
pub fn build_local_diagnostic_summary(
    generated_at: i64,
    app_version: &str,
    daemon_version: Option<String>,
    raw_components: &[ComponentHealthEntry],
) -> LocalDiagnosticSummary {
    let mut preview = RedactionPreview::default();
    let mut components = Vec::with_capacity(raw_components.len());

    for entry in raw_components {
        let (clean_detail, hits) = redact_diagnostic_string(&entry.detail);
        for (rule, masked) in hits {
            preview.total_redactions += 1;
            *preview.counts_by_rule.entry(rule.to_string()).or_insert(0) += 1;
            if preview.samples.len() < 12 {
                preview.samples.push(RedactionSample {
                    field: format!("{}.detail", entry.component),
                    rule: rule.to_string(),
                    before_masked: masked,
                    after: format!("[redacted-{rule}]"),
                });
            }
        }
        components.push(ComponentHealthEntry {
            component: entry.component.clone(),
            status: entry.status,
            last_successful_contact_at: entry.last_successful_contact_at,
            detail: clean_detail,
        });
    }

    LocalDiagnosticSummary {
        generated_at,
        app_version: app_version.to_string(),
        daemon_version,
        components,
        redaction_preview: preview,
    }
}

// ============================================================================
// OT-38.28: Report time spent waiting for local state writes separately from
// query execution
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StorageTimingKind {
    StateWriteWait,
    QueryExecution,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StorageTimingSample {
    pub operation: String,
    pub kind: StorageTimingKind,
    pub duration_ms: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StorageTimingSplit {
    pub write_wait_count: usize,
    pub write_wait_total_ms: f64,
    pub write_wait_p50_ms: f64,
    pub write_wait_p95_ms: f64,
    pub query_exec_count: usize,
    pub query_exec_total_ms: f64,
    pub query_exec_p50_ms: f64,
    pub query_exec_p95_ms: f64,
    pub write_wait_share_percent: f64,
    pub bottleneck: String,
}

/// Classify a span/operation name into either local state write wait (SQLite
/// lock/WAL wait) or query execution (OT-38.28).
pub fn classify_storage_operation(operation: &str) -> Option<StorageTimingKind> {
    let lower = operation.to_ascii_lowercase();
    if lower.contains("write_wait")
        || lower.contains("lock_wait")
        || lower.contains("wal_wait")
        || lower.contains("state.write.wait")
        || lower.contains("sqlite.busy")
    {
        return Some(StorageTimingKind::StateWriteWait);
    }
    if lower.contains("query")
        || lower.contains("select")
        || lower.contains("sqlite.exec")
        || lower.contains("db.read")
        || lower.contains("clickhouse.")
    {
        return Some(StorageTimingKind::QueryExecution);
    }
    None
}

/// Aggregate storage samples into separate local state write wait vs query
/// execution latency metrics (OT-38.28).
pub fn split_storage_timings(samples: &[StorageTimingSample]) -> StorageTimingSplit {
    let mut write_waits = Vec::new();
    let mut query_execs = Vec::new();

    for s in samples {
        if !s.duration_ms.is_finite() || s.duration_ms < 0.0 {
            continue;
        }
        match s.kind {
            StorageTimingKind::StateWriteWait => write_waits.push(s.duration_ms),
            StorageTimingKind::QueryExecution => query_execs.push(s.duration_ms),
        }
    }

    write_waits.sort_by(f64::total_cmp);
    query_execs.sort_by(f64::total_cmp);

    let write_wait_total_ms: f64 = write_waits.iter().sum();
    let query_exec_total_ms: f64 = query_execs.iter().sum();
    let combined = write_wait_total_ms + query_exec_total_ms;
    let write_wait_share_percent = if combined > 0.0 {
        (write_wait_total_ms / combined) * 100.0
    } else {
        0.0
    };
    let bottleneck = if write_wait_share_percent >= 50.0 {
        "local_state_write_wait"
    } else if query_exec_total_ms > 0.0 {
        "query_execution"
    } else {
        "none"
    };

    StorageTimingSplit {
        write_wait_count: write_waits.len(),
        write_wait_total_ms,
        write_wait_p50_ms: percentile(&write_waits, 0.50),
        write_wait_p95_ms: percentile(&write_waits, 0.95),
        query_exec_count: query_execs.len(),
        query_exec_total_ms,
        query_exec_p50_ms: percentile(&query_execs, 0.50),
        query_exec_p95_ms: percentile(&query_execs, 0.95),
        write_wait_share_percent,
        bottleneck: bottleneck.to_string(),
    }
}

/// Split raw telemetry spans directly into local state write wait vs query
/// execution metrics (OT-38.28).
pub fn split_storage_spans(spans: &[crate::SpanRecord]) -> StorageTimingSplit {
    let samples: Vec<StorageTimingSample> = spans
        .iter()
        .filter_map(|s| {
            let kind = classify_storage_operation(&s.name)?;
            Some(StorageTimingSample {
                operation: s.name.clone(),
                kind,
                duration_ms: s.duration_ms,
            })
        })
        .collect();
    split_storage_timings(&samples)
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarizes_restored_session_reconnect_timings() {
        let samples = vec![
            SessionReconnectSample {
                session_id: "sess-a".into(),
                reconnect_ms: 40,
                replay_frames: 3,
                required_snapshot: false,
                reconnected_at: 1000,
            },
            SessionReconnectSample {
                session_id: "sess-b".into(),
                reconnect_ms: 210,
                replay_frames: 0,
                required_snapshot: true,
                reconnected_at: 1001,
            },
            SessionReconnectSample {
                session_id: "sess-c".into(),
                reconnect_ms: 90,
                replay_frames: 8,
                required_snapshot: false,
                reconnected_at: 1002,
            },
        ];
        let summary = summarize_session_reconnects(&samples);
        assert_eq!(summary.session_count, 3);
        assert_eq!(summary.total_reconnect_ms, 340);
        assert_eq!(summary.slowest_session_id.as_deref(), Some("sess-b"));
        assert_eq!(summary.snapshot_resync_count, 1);
        assert_eq!(summary.max_ms, 210);
    }

    #[test]
    fn tracks_memory_growth_per_long_lived_view() {
        let samples = vec![
            ViewMemorySample {
                view_id: "main".into(),
                route: "/threads".into(),
                timestamp_secs: 0,
                rss_mb: 120.0,
            },
            ViewMemorySample {
                view_id: "main".into(),
                route: "/threads".into(),
                timestamp_secs: 3600,
                rss_mb: 175.0,
            },
            ViewMemorySample {
                view_id: "otto-tray".into(),
                route: "/tray".into(),
                timestamp_secs: 0,
                rss_mb: 45.0,
            },
            ViewMemorySample {
                view_id: "otto-tray".into(),
                route: "/tray".into(),
                timestamp_secs: 3600,
                rss_mb: 48.0,
            },
        ];
        let growth = analyze_view_memory_growth(&samples);
        assert_eq!(growth.len(), 2);
        assert_eq!(growth[0].view_id, "main");
        assert!((growth[0].delta_mb - 55.0).abs() < 1e-6);
        assert!(growth[0].flagged_growth);
        assert_eq!(growth[1].view_id, "otto-tray");
        assert!(!growth[1].flagged_growth);
    }

    #[test]
    fn compares_interaction_latency_before_and_after_upgrade() {
        let before = vec![
            VersionOperationLatency {
                operation: "ui.tab_switch".into(),
                p50_ms: 14.0,
                p95_ms: 35.0,
                samples: 200,
            },
            VersionOperationLatency {
                operation: "ui.command_palette".into(),
                p50_ms: 28.0,
                p95_ms: 80.0,
                samples: 120,
            },
        ];
        let after = vec![
            VersionOperationLatency {
                operation: "ui.tab_switch".into(),
                p50_ms: 12.0,
                p95_ms: 22.0,
                samples: 210,
            },
            VersionOperationLatency {
                operation: "ui.command_palette".into(),
                p50_ms: 48.0,
                p95_ms: 130.0,
                samples: 140,
            },
        ];
        let cmp = compare_upgrade_latency("0.8.5", &before, "0.8.6", &after);
        assert_eq!(cmp.verdict, "regressed");
        assert_eq!(cmp.regressed_count, 1);
        assert_eq!(cmp.improved_count, 1);
        assert_eq!(cmp.operations[0].operation, "ui.command_palette");
        assert_eq!(cmp.operations[0].status, "regressed");
        assert_eq!(cmp.operations[1].operation, "ui.tab_switch");
        assert_eq!(cmp.operations[1].status, "improved");
    }

    #[test]
    fn generates_local_diagnostic_summary_with_last_contact_and_redaction_preview() {
        let summary = build_local_diagnostic_summary(
            1_700_000_500,
            "0.8.6",
            Some("0.8.6".into()),
            &[
                ComponentHealthEntry {
                    component: "daemon".into(),
                    status: ComponentStatus::Healthy,
                    last_successful_contact_at: Some(1_700_000_498),
                    detail: "db at /Users/alice/Library/Otto/otto.db token=sk-secret999 ok".into(),
                },
                ComponentHealthEntry {
                    component: "updater".into(),
                    status: ComponentStatus::Degraded,
                    last_successful_contact_at: Some(1_700_000_100),
                    detail: "retry https://github.com/otto/otto contact alice@example.com".into(),
                },
            ],
        );
        assert_eq!(summary.components.len(), 2);
        assert_eq!(
            summary.components[0].last_successful_contact_at,
            Some(1_700_000_498)
        );
        assert!(!summary.components[0].detail.contains("/Users/alice"));
        assert!(!summary.components[0].detail.contains("sk-secret999"));
        assert!(!summary.components[1].detail.contains("alice@example.com"));
        assert_eq!(summary.redaction_preview.total_redactions, 4);
        assert_eq!(
            summary.redaction_preview.counts_by_rule.get("path"),
            Some(&1)
        );
        assert_eq!(
            summary.redaction_preview.counts_by_rule.get("secret"),
            Some(&1)
        );
        assert_eq!(
            summary.redaction_preview.counts_by_rule.get("url"),
            Some(&1)
        );
        assert_eq!(
            summary.redaction_preview.counts_by_rule.get("email"),
            Some(&1)
        );
    }

    #[test]
    fn reports_local_state_write_wait_separately_from_query_execution() {
        let samples = vec![
            StorageTimingSample {
                operation: "sqlite.write_wait".into(),
                kind: StorageTimingKind::StateWriteWait,
                duration_ms: 48.0,
            },
            StorageTimingSample {
                operation: "state.write_wait".into(),
                kind: StorageTimingKind::StateWriteWait,
                duration_ms: 72.0,
            },
            StorageTimingSample {
                operation: "sqlite.query.sessions".into(),
                kind: StorageTimingKind::QueryExecution,
                duration_ms: 6.0,
            },
            StorageTimingSample {
                operation: "sqlite.query.messages".into(),
                kind: StorageTimingKind::QueryExecution,
                duration_ms: 14.0,
            },
        ];
        let split = split_storage_timings(&samples);
        assert_eq!(split.write_wait_count, 2);
        assert!((split.write_wait_total_ms - 120.0).abs() < 1e-6);
        assert_eq!(split.query_exec_count, 2);
        assert!((split.query_exec_total_ms - 20.0).abs() < 1e-6);
        assert!(split.write_wait_share_percent > 85.0);
        assert_eq!(split.bottleneck, "local_state_write_wait");
        assert_eq!(
            classify_storage_operation("sqlite.wal_wait"),
            Some(StorageTimingKind::StateWriteWait)
        );
        assert_eq!(
            classify_storage_operation("sqlite.query.list"),
            Some(StorageTimingKind::QueryExecution)
        );
    }
}
