use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// Built-in test-file exclude globs appended when `ScanSettings::include_tests` is `false`.
pub const TEST_EXCLUDE_GLOBS: &[&str] = &[
    "**/*_test.go",
    "**/*.test.*",
    "**/*.spec.*",
    "**/__tests__/**",
    "**/test/**",
    "**/tests/**",
    "**/testdata/**",
    "**/fixtures/**",
    "**/mocks/**",
    "**/*_mock.*",
    "**/mock_*.go",
    "**/*Test.java",
    "**/*ITCase.java",
    "**/*CTCase.java",
    "**/test_*.py",
    "**/*_test.py",
    "**/*_test.rs",
];

fn default_true() -> bool {
    true
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Check {
    Vulnerability,
    Secret,
    Misconfiguration,
    License,
    Sast,
    Dast,
    Edge,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ScanSettings {
    pub checks: Vec<Check>,
    pub excludes: Vec<String>,
    pub parallelism: u8,
    pub memory_mib: u32,
    pub timeout_secs: u32,
    #[serde(default = "default_true")]
    pub include_tests: bool,
    #[serde(default)]
    pub excluded_roots: Vec<String>,
    #[serde(default)]
    pub root_excludes: BTreeMap<String, Vec<String>>,
}

impl Default for ScanSettings {
    fn default() -> Self {
        Self {
            checks: vec![
                Check::Vulnerability,
                Check::Secret,
                Check::Misconfiguration,
                Check::Sast,
            ],
            excludes: Vec::new(),
            parallelism: 1,
            memory_mib: 1024,
            // Per scanner invocation. 180 s failed Opengrep on mid-size repos
            // (a 2.8k-file Java project needed ~520 s, Juice Shop >180 s) on a
            // busy machine, where scanners run at background priority. The
            // 900 s cap in `service::validate` still bounds a hung scanner.
            timeout_secs: 600,
            include_tests: true,
            excluded_roots: Vec::new(),
            root_excludes: BTreeMap::new(),
        }
    }
}

impl ScanSettings {
    /// Returns the deduplicated exclude globs effective for scanning `root`:
    /// global `excludes` + `root_excludes[root]` + built-in test globs when
    /// `include_tests` is `false`.
    pub fn effective_excludes_for_root(&self, root: &Path) -> Vec<String> {
        let mut combined = Vec::with_capacity(
            self.excludes.len()
                + if self.include_tests {
                    0
                } else {
                    TEST_EXCLUDE_GLOBS.len()
                },
        );
        let mut push_unique = |pattern: &str| {
            if !pattern.is_empty() && !combined.iter().any(|existing| existing == pattern) {
                combined.push(pattern.to_owned());
            }
        };
        for pattern in &self.excludes {
            push_unique(pattern);
        }
        let root_str = root.to_string_lossy();
        let trimmed = root_str.trim_end_matches('/');
        if let Some(entries) = self.root_excludes.get(root_str.as_ref()).or_else(|| {
            (trimmed != root_str.as_ref())
                .then(|| self.root_excludes.get(trimmed))
                .flatten()
        }) {
            for pattern in entries {
                push_unique(pattern);
            }
        } else {
            // Also check entries stored with trailing slash.
            let with_slash = format!("{trimmed}/");
            if let Some(entries) = self.root_excludes.get(&with_slash) {
                for pattern in entries {
                    push_unique(pattern);
                }
            }
        }
        if !self.include_tests {
            for pattern in TEST_EXCLUDE_GLOBS {
                push_unique(pattern);
            }
        }
        combined
    }

    /// Returns whether `root` is listed in `excluded_roots` (normalizing trailing slashes).
    pub fn is_root_excluded(&self, root: &Path) -> bool {
        let target = root.to_string_lossy();
        let target_trimmed = target.trim_end_matches('/');
        self.excluded_roots
            .iter()
            .any(|entry| entry.trim().trim_end_matches('/') == target_trimmed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Critical,
    High,
    Medium,
    Low,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingRelevance {
    Applicable,
    RuntimeMitigated,
    LowConfidence,
    Unreachable,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeverityCounts {
    pub critical: u32,
    pub high: u32,
    pub medium: u32,
    pub low: u32,
    pub unknown: u32,
}

impl SeverityCounts {
    pub fn from_findings(findings: &[Finding]) -> Self {
        let mut counts = Self::default();
        for finding in findings {
            counts.add(finding.severity);
        }
        counts
    }

    pub fn add(&mut self, severity: Severity) {
        match severity {
            Severity::Critical => self.critical = self.critical.saturating_add(1),
            Severity::High => self.high = self.high.saturating_add(1),
            Severity::Medium => self.medium = self.medium.saturating_add(1),
            Severity::Low => self.low = self.low.saturating_add(1),
            Severity::Unknown => self.unknown = self.unknown.saturating_add(1),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SarifColumnKind {
    #[serde(rename = "utf16CodeUnits")]
    Utf16,
    #[serde(rename = "unicodeCodePoints")]
    CodePoints,
    #[serde(rename = "unknown")]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SarifSource {
    /// Zero-based ordinal within the original file. An opaque run name can
    /// contain workstation paths and is deliberately not retained.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_index: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column_kind: Option<SarifColumnKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_column: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_column: Option<u64>,
}

/// Structured suppression record aligned with SARIF v2.1.0 §3.35 (`suppression`).
/// Populated by workspace policy-as-code files (`.ottoignore`, `.snyk`) or
/// imported from SARIF `results[].suppressions[]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindingSuppression {
    /// SARIF suppression kind (`"inSource"` or `"external"`).
    pub kind: String,
    /// SARIF suppression status (`"accepted"` or `"underReview"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// Human-readable justification (strictly redacted; never echoes secrets).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justification: Option<String>,
    /// Optional RFC 3339 expiry timestamp (e.g. `"2027-01-01T00:00:00Z"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    /// Workspace-relative policy file that authored this suppression (e.g. `".ottoignore"`, `".snyk"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_file: Option<String>,
    /// Optional policy author / approver identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    /// Display metadata supplied by an imported report, never an engine selector.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sarif_source: Option<Box<SarifSource>>,
    pub fingerprint: String,
    pub engine: String,
    pub check: Check,
    pub severity: Severity,
    pub root: String,
    pub path: String,
    pub line: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_line: Option<u64>,
    pub rule: String,
    pub title: String,
    pub description: String,
    pub fix: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cve_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cwe_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed_version: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_severity: Option<Severity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relevance: Option<FindingRelevance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mitigation_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reachability: Option<Reachability>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suppressions: Vec<FindingSuppression>,
}

impl Finding {
    /// True when the finding carries at least one active accepted suppression
    /// (from workspace `.ottoignore`/`.snyk` policy-as-code or imported SARIF).
    pub fn is_policy_suppressed(&self) -> bool {
        self.suppressions
            .iter()
            .any(|s| s.status.as_deref() != Some("underReview"))
    }
}

/// Evidence associated with one scanner result, never source text or runtime inputs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reachability {
    pub state: ReachState,
    pub steps: Vec<ReachStep>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReachState {
    Called,
    NoCallFound,
    FlowReported,
    DependencyOnly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReachStep {
    /// Index into this scan's immutable scanned_roots for a different repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanStage {
    Queued,
    WaitingIdle,
    Preparing,
    Hashing,
    Scanning,
    Saving,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanProgress {
    pub stage: ScanStage,
    pub message: String,
    pub total_steps: u32,
    pub completed_steps: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_engine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_root: Option<String>,
    pub roots_total: u32,
    pub roots_completed: u32,
    pub findings_so_far: u32,
    pub by_severity: SeverityCounts,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScanMetrics {
    pub wall_ms: u64,
    pub peak_cpu_percent: f64,
    pub peak_rss_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineVersion {
    pub version: String,
    pub updated_at: String,
    pub checked_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanMode {
    Cached,
    Incremental,
    Full,
}

/// Explicit Git working-tree and index cleanliness status recorded at scan time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkingTreeStatus {
    Clean,
    Dirty,
    Unavailable,
}

/// Sanitized version-control provenance recorded for a scanned repository root.
/// Never stores embedded credentials or workstation-local absolute paths.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VcsProvenance {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_uri: Option<String>,
    /// Full 40-char SHA-1 or 64-char SHA-256 Git commit identifier (lowercase hex).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub dirty: bool,
    /// Explicit working-tree/index status so unavailable git status is never
    /// conflated with a certified clean checkout (OT-18.19).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dirty_status: Option<WorkingTreeStatus>,
}

impl VcsProvenance {
    /// Effective working-tree status, honoring legacy saved rows without
    /// `dirty_status` while preserving explicit `Unavailable`.
    pub fn effective_working_tree_status(&self) -> WorkingTreeStatus {
        if let Some(status) = self.dirty_status {
            return status;
        }
        if self.dirty {
            WorkingTreeStatus::Dirty
        } else {
            WorkingTreeStatus::Clean
        }
    }
}

/// Scanner rule-pack, advisory database, and active-rule coverage provenance
/// captured for one engine execution so release comparisons distinguish code
/// changes from scanner, rule-pack, or vulnerability database changes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineProvenance {
    /// Content hash or version identifier of the rule pack executed by this engine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_pack_revision: Option<String>,
    /// RFC 3339 timestamp of the advisory database snapshot (e.g. Trivy DB `UpdatedAt`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub db_updated_at: Option<String>,
    /// Immutable digest of the advisory database artifact (e.g. `sha256:...`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub db_digest: Option<String>,
    /// Sorted, deduplicated active rule IDs evaluated during this engine run,
    /// allowing comparisons to detect dropped rules and report lost coverage.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_rules: Vec<String>,
    /// True when `active_rules` was explicitly recorded (even if empty `[]`),
    /// separating known zero-rule coverage from unknown/unrecorded rule sets.
    #[serde(default, skip_serializing_if = "is_false")]
    pub active_rules_recorded: bool,
    /// Sanitized Git VCS provenance captured alongside this scan run (hoisted
    /// onto `ScanSummary.vcs_provenance` when loaded from storage).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vcs_provenance: Vec<VcsProvenance>,
    /// Independently recorded workspace dependency-graph digest captured at
    /// scan time so remediation proof verification binds to the intended graph
    /// (OT-18.02).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_graph_digest: Option<String>,
    /// Workspace manifest/lockfile completeness health recorded at scan time
    /// (OT-18.14).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub manifest_health: Vec<crate::report_quality::ManifestHealthInput>,
    /// Monorepo workspace definitions discovered from workspace manifests and
    /// CODEOWNERS at scan time (OT-18.09, OT-18.10, OT-18.12).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workspaces: Vec<crate::report_quality::WorkspaceDefinition>,
    /// Sorted unique installed package inventory recorded from workspace
    /// lockfiles/manifests at scan time (`None` when unrecorded; OT-18.07).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_packages: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineRun {
    pub name: String,
    pub version: EngineVersion,
    pub metrics: ScanMetrics,
    pub mode: ScanMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<EngineProvenance>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanStatus {
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
}

/// What started a scan: a person (`manual`) or the project schedule.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanTrigger {
    #[default]
    Manual,
    Scheduled,
}

/// An engine that did not contribute to an otherwise completed scan:
/// refused before it started (`failed: false`) or failed while running.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineNote {
    pub engine: String,
    pub reason: String,
    pub failed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanSummary {
    pub id: String,
    pub status: ScanStatus,
    pub created_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub engine: Option<EngineVersion>,
    pub metrics: Option<ScanMetrics>,
    pub error: Option<String>,
    pub count: u32,
    pub engines: Vec<EngineRun>,
    #[serde(default)]
    pub trigger: ScanTrigger,
    #[serde(default)]
    pub skipped: Vec<EngineNote>,
    #[serde(default)]
    pub scanned_roots: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<ScanProgress>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vcs_provenance: Vec<VcsProvenance>,
    /// Independently recorded workspace dependency-graph digest captured at
    /// scan time (OT-18.02).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_graph_digest: Option<String>,
    /// Workspace manifest/lockfile completeness health recorded at scan time
    /// (OT-18.14).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub manifest_health: Vec<crate::report_quality::ManifestHealthInput>,
    /// Monorepo workspace definitions recorded at scan time (OT-18.09/10/12).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workspaces: Vec<crate::report_quality::WorkspaceDefinition>,
    /// Installed package inventory recorded at scan time (OT-18.07).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_packages: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanDetail {
    pub scan: ScanSummary,
    pub findings: Vec<Finding>,
    pub annotations: FindingAnnotations,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<ScanProgress>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by_severity: Option<SeverityCounts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finding_count: Option<u32>,
    /// Baseline-linked dependency remediation verification proofs computed
    /// against the scan's independently recorded graph digest (OT-18.02).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remediation_proofs: Vec<crate::remediation_proof::RemediationProof>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectScans {
    pub settings: ScanSettings,
    pub engine: Option<EngineVersion>,
    pub scans: Vec<ScanSummary>,
    pub opengrep: Option<EngineVersion>,
    pub nuclei: Option<EngineVersion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gosec: Option<EngineVersion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gitleaks: Option<EngineVersion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub govulncheck: Option<EngineVersion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zap: Option<EngineVersion>,
    pub schedule: Option<Schedule>,
    pub baseline: Option<String>,
    #[serde(default)]
    pub roots: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_detail: Option<ScanDetail>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartScanRequest {
    #[serde(default)]
    pub roots: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleInput {
    pub cron: String,
    pub timezone: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Schedule {
    pub cron: String,
    pub timezone: String,
    pub next_runs: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FindingAnnotations {
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub outcomes: std::collections::BTreeMap<String, ReviewOutcome>,
    pub existing: Vec<String>,
    pub baseline: Vec<String>,
    pub suppressions: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub in_progress: std::collections::BTreeMap<String, LinkedPr>,
    #[serde(default)]
    pub false_positives: std::collections::BTreeSet<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkedPr {
    pub repo_id: String,
    pub number: u32,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum FindingDecision {
    NotRelevant {
        reason: String,
        #[serde(default)]
        false_positive: bool,
    },
    InProgress {
        repo_id: String,
        number: u32,
    },
    Reopen,
}

/// More precise intent for a compatible open or not-relevant decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewOutcome {
    Confirmed,
    Deferred,
    AcceptedRisk,
    Duplicate,
    Open,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ManageScan {
    PreviewSchedule {
        schedule: ScheduleInput,
    },
    SetSchedule {
        schedule: Option<ScheduleInput>,
    },
    DismissFindings {
        scan_id: String,
        fingerprints: Vec<String>,
        reason: String,
        #[serde(default)]
        false_positive: bool,
    },
    ReviewFinding {
        scan_id: String,
        fingerprint: String,
        decision: FindingDecision,
        #[serde(default)]
        previous: Option<FindingDecision>,
        #[serde(default)]
        expires_at: Option<chrono::DateTime<chrono::Utc>>,
        #[serde(default)]
        outcome: Option<ReviewOutcome>,
        #[serde(default)]
        expected_event: Option<i64>,
    },
    SetSuppression {
        fingerprint: String,
        reason: Option<String>,
    },
    SetBaseline {
        scan_id: Option<String>,
    },
    ImportSarif {
        sarif: serde_json::Value,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeProviderKind {
    Cloudflare,
}

impl EdgeProviderKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cloudflare => "cloudflare",
        }
    }
}

impl std::fmt::Display for EdgeProviderKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for EdgeProviderKind {
    type Err = otto_core::Error;

    fn from_str(raw: &str) -> otto_core::Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "cloudflare" => Ok(Self::Cloudflare),
            other => Err(otto_core::Error::Invalid(format!(
                "Unsupported edge security provider '{other}'."
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeProviderDescriptor {
    pub id: EdgeProviderKind,
    pub name: String,
    pub resource_label: String,
    pub resource_placeholder: String,
    pub account_label: String,
    pub token_label: String,
    pub token_hint: String,
    pub capabilities: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeProviderConfig {
    pub provider: EdgeProviderKind,
    pub resource_id: String,
    pub label: String,
    pub account_id: String,
    pub has_token: bool,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectEdgeSecurity {
    pub providers: Vec<EdgeProviderConfig>,
    pub supported: Vec<EdgeProviderDescriptor>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpsertEdgeProviderRequest {
    pub resource_id: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub api_token: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EdgeAuditResponse {
    pub provider: EdgeProviderKind,
    pub scan_id: String,
    pub findings_count: u32,
    pub summary: ScanSummary,
}
