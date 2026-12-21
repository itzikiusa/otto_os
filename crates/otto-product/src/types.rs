//! Request DTOs and response types for the Product Story Analysis feature.
//! These live here, not in otto-core, as they are feature-specific.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use otto_state::{
    ProductAnalysis, ProductAnalysisAgent, ProductStory, ProductStoryVersion, ProductTestcase,
    ProductTestcaseRun,
};

// ---------------------------------------------------------------------------
// Request DTOs
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct ImportStoryReq {
    pub source_kind: String,
    pub account_id: String,
    pub source_key: String,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub watch_enabled: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
pub struct UpdateStoryReq {
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub stage: Option<String>,
    #[serde(default)]
    pub watch_enabled: Option<bool>,
    #[serde(default)]
    pub watch_cadence_min: Option<i64>,
    #[serde(default)]
    pub tags: Option<String>,
    /// Epic tree: `"parent_id": null` DETACHES (Some(None)); absent = unchanged.
    #[serde(default, deserialize_with = "de_double_option")]
    pub parent_id: Option<Option<String>>,
    /// `story` | `epic` | `doc` — anything else is a 400.
    #[serde(default)]
    pub tree_kind: Option<String>,
    #[serde(default)]
    pub folder: Option<String>,
}

/// Distinguish "key absent" from "key present and null" for `parent_id`.
fn de_double_option<'de, D, T>(de: D) -> std::result::Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Some(Option::<T>::deserialize(de)?))
}

/// `POST /product/stories/{sid}/children` body — a child filed under the epic
/// `sid`. `tree_kind` defaults to `doc` (a lightweight design note / spec
/// section); `story` gives the child the full tab strip. `epic` is rejected.
#[derive(Debug, Default, Deserialize)]
pub struct CreateChildReq {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub tree_kind: Option<String>,
    #[serde(default)]
    pub folder: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct NewQuestionReq {
    pub text: String,
    #[serde(default)]
    pub rationale: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct UpdateQuestionReq {
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub rationale: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub answer: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct PostQuestionsReq {
    pub ids: Vec<String>,
    #[serde(default)]
    pub format: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct NewNoteReq {
    pub body: String,
    #[serde(default)]
    pub section: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateNoteReq {
    pub body: String,
}

#[derive(Debug, Default, Clone, Deserialize)]
pub struct PublishVersionReq {
    /// Optional reviewed body override (e.g. locally restored terminology from
    /// OT-32.20, or explicitly resolved 3-way merge text from OT-32.02).
    /// Never mutates the original suggested version row.
    #[serde(default)]
    pub body_md: Option<String>,
    /// Exact Jira remote description reviewed during 3-way conflict resolution
    /// (OT-32.02). Publishing verifies live remote still matches this revision
    /// and rejects subsequent drift with 409 Conflict.
    #[serde(default)]
    pub reviewed_remote_body_md: Option<String>,
    /// Exact Confluence page version reviewed during merge preview (OT-32.02).
    /// Publishing verifies live page version still matches and rejects drift.
    #[serde(default)]
    pub reviewed_remote_version: Option<i64>,
}

/// Optional request body for `POST /product/versions/{vid}/merge-preview`
/// (OT-32.02 / OT-32.20) so locally restored terminology can be previewed
/// against base and live remote without mutating the original version.
#[derive(Debug, Default, Clone, Deserialize)]
pub struct PreviewMergeReq {
    #[serde(default)]
    pub body_md: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct NewLearningReq {
    pub kind: String,
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub tags: Option<String>,
    #[serde(default)]
    pub refs: Option<Value>,
    #[serde(default)]
    pub source_story_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct UpdateLearningReq {
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub tags: Option<String>,
    #[serde(default)]
    pub refs: Option<Value>,
    #[serde(default)]
    pub active: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
pub struct UpdateTestcaseReq {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub priority: Option<String>,
    #[serde(default)]
    pub steps: Option<Value>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub review_note: Option<String>,
    #[serde(default)]
    pub order_idx: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
pub struct PublishTestsReq {
    #[serde(default)]
    pub space_key: Option<String>,
    #[serde(default)]
    pub parent_id: Option<String>,
}

/// `POST /product/testcase-runs/{rid}/testcases/reorder` — persist a new
/// display ordering for the run's cases.  The full ordered list of ids must be
/// provided; any id not in `ordered_ids` keeps its current `order_idx`.
#[derive(Debug, Deserialize)]
pub struct ReorderTestcasesReq {
    pub ordered_ids: Vec<otto_core::Id>,
}

/// `POST /product/testcase-runs/{rid}/testcases/bulk-approve` — approve a
/// selected subset of draft test cases without approving the whole run.
#[derive(Debug, Deserialize)]
pub struct BulkApproveTestcasesReq {
    pub ids: Vec<otto_core::Id>,
}

#[derive(Debug, Default, Deserialize)]
pub struct AnalyzeReq {
    #[serde(default)]
    pub agents: Vec<AnalyzeAgentReq>,
    /// Provider for the final consolidating summarizer agent (defaults to the
    /// workspace/global default provider when omitted).
    #[serde(default)]
    pub summarizer_provider: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    /// Optional instruction all analysis agents should pay special attention to.
    /// Written near the top of the context file so agents prioritize it.
    #[serde(default)]
    pub focus: Option<String>,
}

/// One analysis lens. It runs once per provider in `providers` (each as its own
/// real, openable session), so a single lens can be analyzed by claude AND
/// codex AND agy. Empty `providers` falls back to the default provider.
#[derive(Debug, Deserialize)]
pub struct AnalyzeAgentReq {
    pub skill: String,
    pub name: Option<String>,
    #[serde(default)]
    pub providers: Vec<String>,
    pub model: Option<String>,
}

/// Request body for the `POST …/rewrite` endpoint.
#[derive(Debug, Default, Deserialize)]
pub struct RewriteReq {
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    /// Optional instruction the writer agent should pay special attention to.
    #[serde(default)]
    pub focus: Option<String>,
}

/// Request body for the `POST …/testcases/generate` endpoint.
#[derive(Debug, Default, Deserialize)]
pub struct GenerateTestsReq {
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    /// Optional instruction the test-generation agent should pay special attention to.
    #[serde(default)]
    pub focus: Option<String>,
}

/// Request body for the `POST …/plan/generate` endpoint.
///
/// Multi-agent, mirroring `AnalyzeReq`: when `providers` has >1 entry, one
/// planning agent runs per provider (each as its own real, openable session,
/// visible side-by-side), and a summarizer consolidates their plans into one.
/// `provider` is kept for single-agent back-compat — old callers that send only
/// `provider` still work unchanged.
#[derive(Debug, Default, Deserialize)]
pub struct GeneratePlanReq {
    /// Single-provider back-compat. Used only when `providers` is empty.
    #[serde(default)]
    pub provider: Option<String>,
    /// Multi-agent providers: one planning session per entry. Empty falls back
    /// to `[provider]` (or the workspace/global default).
    #[serde(default)]
    pub providers: Vec<String>,
    /// Provider for the consolidating summarizer agent (only used when >1
    /// planning agent ran). Defaults to the workspace/global default provider.
    #[serde(default)]
    pub summarizer_provider: Option<String>,
    /// When `false`, agents run fully unattended (an autonomy directive is
    /// prepended instructing them NOT to ask the user questions). `None` is
    /// treated as non-interactive (the default) — the same as `Some(false)`.
    #[serde(default)]
    pub interactive: Option<bool>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    /// Optional instruction the planning agent should pay special attention to.
    #[serde(default)]
    pub focus: Option<String>,
}

/// Request body for the `POST …/plan` endpoint. Persists PO checkbox toggles by
/// overwriting the latest `kind="plan"` version's body in place (no new version).
#[derive(Debug, Deserialize)]
pub struct SavePlanReq {
    pub body_md: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct NewDraftReq {
    #[serde(default)]
    pub title: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateDraftReq {
    pub title: String,
    pub body_md: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct NewTranscriptReq {
    #[serde(default)]
    pub title: Option<String>,
    pub body: String,
}

/// Exact source snapshot reviewed before an outward publication. The digest
/// binds mutable draft versions and the no-version empty-body fallback too.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewedContent {
    pub version_id: Option<String>,
    pub body_sha256: String,
    pub title: String,
    pub source_kind: String,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublishAsRfcReq {
    /// Optional binding for a workflow's frozen account destination.
    #[serde(default)]
    pub reviewed_account_url: Option<String>,
    #[serde(default)]
    pub reviewed_content: Option<ReviewedContent>,
    pub account_id: String,
    pub space_key: String,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublishAsStoryReq {
    /// Optional binding for a workflow's frozen account destination.
    #[serde(default)]
    pub reviewed_account_url: Option<String>,
    #[serde(default)]
    pub reviewed_content: Option<ReviewedContent>,
    pub account_id: String,
    pub project_key: String,
    pub issue_type: String,
}

// ---------------------------------------------------------------------------
// Response types
// ---------------------------------------------------------------------------

/// Detailed story view: the story, its editable draft/imported source and counts.
#[derive(Debug, Clone, Serialize)]
pub struct ProductStoryDetail {
    pub story: ProductStory,
    /// Latest `draft` revision for local drafts; latest `source` for imports.
    pub source: Option<ProductStoryVersion>,
    pub counts: StoryCounts,
}

/// Aggregate counts for a story's child collections.
#[derive(Debug, Clone, Serialize)]
pub struct StoryCounts {
    pub versions: i64,
    pub analyses: i64,
    pub open_questions: i64,
    pub notes: i64,
    pub testcases: i64,
}

/// Detailed analysis view: the analysis itself + all its agents.
#[derive(Debug, Clone, Serialize)]
pub struct ProductAnalysisDetail {
    pub analysis: ProductAnalysis,
    pub agents: Vec<ProductAnalysisAgent>,
}

/// Detailed testcase-run view: one run bundled with all its test cases.
#[derive(Debug, Clone, Serialize)]
pub struct ProductTestcaseRunDetail {
    pub run: ProductTestcaseRun,
    pub cases: Vec<ProductTestcase>,
}

/// One named section of an inject bundle.
#[derive(Debug, Clone, Serialize)]
pub struct InjectSection {
    pub heading: String,
    pub body: String,
}

/// Consolidated context bundle for agent injection.
#[derive(Debug, Clone, Serialize)]
pub struct InjectBundle {
    pub markdown: String,
    pub sections: Vec<InjectSection>,
}

/// Request body for `POST …/inject-session`.
#[derive(Debug, Default, Deserialize)]
pub struct InjectSessionReq {
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
}

/// Optional request body for `POST /product/stories/{sid}/plan/impact` (OT-32.01).
#[derive(Debug, Default, Deserialize)]
pub struct PlanImpactReq {
    /// Baseline story version id (defaults to the newest story body version at
    /// or before the latest plan version).
    #[serde(default)]
    pub base_version_id: Option<String>,
    /// Target story version id (defaults to the newest story body version).
    #[serde(default)]
    pub target_version_id: Option<String>,
    /// Optional inline updated requirement markdown to preview impact against
    /// before saving a new story version.
    #[serde(default)]
    pub updated_body_md: Option<String>,
}

/// Request body for `POST /product/stories/{sid}/provenance/confirm` (OT-32.03).
#[derive(Debug, Deserialize)]
pub struct ConfirmAssumptionReq {
    pub criterion_id: String,
    #[serde(default)]
    pub criterion_text: Option<String>,
    pub decision_note: String,
    /// Defaults to `true` (confirmed); pass `false` to explicitly reject.
    #[serde(default = "default_confirm_true")]
    pub confirmed: bool,
}

fn default_confirm_true() -> bool {
    true
}

/// Optional request body for `POST /product/stories/{sid}/intelligence` (Pass 5 OT-32.04..OT-32.25).
#[derive(Debug, Default, Deserialize)]
pub struct StoryIntelligenceReq {
    /// Optional inline local draft markdown (falls back to latest draft/source version).
    #[serde(default)]
    pub local_draft_md: Option<String>,
    /// Optional newer remote fixture issue revision markdown for offline comparison.
    #[serde(default)]
    pub remote_revision_md: Option<String>,
    /// Optional remote issue status name for OT-32.10 mapping check.
    #[serde(default)]
    pub remote_status: Option<String>,
    /// Optional stakeholder-reviewed baseline markdown (OT-32.08).
    #[serde(default)]
    pub reviewed_body_md: Option<String>,
    #[serde(default)]
    pub reviewed_label: Option<String>,
    /// Optional Jira links for OT-32.07 / OT-32.25.
    #[serde(default)]
    pub links: Vec<otto_issues::JiraLink>,
    /// Optional available Jira transitions for OT-32.10 / OT-32.11.
    #[serde(default)]
    pub transitions: Vec<otto_issues::JiraTransition>,
    /// Optional custom terminology terms for OT-32.06 / OT-32.20.
    #[serde(default)]
    pub glossary_terms: Vec<String>,
    /// Optional release notes draft for OT-32.24.
    #[serde(default)]
    pub release_notes_md: Option<String>,
    /// Optional custom redaction terms for OT-32.22.
    #[serde(default)]
    pub custom_redaction_terms: Vec<String>,
    /// Optional explicit source document refs for OT-32.18 preflight.
    #[serde(default)]
    pub source_refs: Vec<crate::delivery_intel::SourceDocumentRef>,
    /// Optional explicit discussion / conversation messages for OT-32.04 and OT-32.19.
    #[serde(default)]
    pub discussion_messages: Vec<crate::discovery_intel::DiscoveryMessage>,
}

/// Unified Pass 5 story intelligence snapshot (strictly local, zero external writes).
#[derive(Debug, Clone, Serialize)]
pub struct StoryIntelligenceReport {
    pub story_id: String,
    pub story_key: String,
    pub mutually_exclusive_examples: Vec<crate::story_quality::MutuallyExclusivePair>,
    pub undefined_domain_terms: Vec<crate::story_quality::UndefinedDomainTerm>,
    pub delivery_splits: crate::story_quality::DeliverySplitReport,
    pub negative_test_gaps: crate::story_quality::NegativeTestGapReport,
    pub numeric_limit_conflicts: Vec<crate::story_quality::NumericLimitConflict>,
    pub requirement_lifecycle: crate::story_quality::RequirementLifecycleReport,
    pub discovery_answer_links: crate::discovery_intel::DiscoveryAnswerLinkReport,
    pub grouped_open_questions: crate::discovery_intel::GroupedOpenQuestions,
    pub stakeholder_review_diff: crate::discovery_intel::StakeholderReviewDiffReport,
    pub discussion_summary: crate::discovery_intel::DiscussionSummaryReport,
    pub redacted_preview: crate::discovery_intel::RedactedDiscoveryPreview,
    pub external_dependencies: otto_issues::preflight::ExternalDependenciesReport,
    pub formatting_loss: otto_issues::preflight::FormattingLossPreview,
    pub status_transition_mapping: otto_issues::preflight::StatusTransitionResolution,
    pub replaced_attachments: crate::delivery_intel::ReplacedAttachmentsReport,
    pub source_access_preflight: crate::delivery_intel::SourceAccessPreflight,
    pub scope_estimate_comparison: crate::delivery_intel::ScopeEstimateComparison,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_notes_traceability: Option<crate::delivery_intel::ReleaseNotesTraceabilityReport>,
    pub admin_setup_readiness: crate::delivery_intel::AdminSetupReadinessReport,
    pub external_update_sent: bool,
}

/// Request body for `POST /product/stories/{sid}/format-preview` (OT-32.09).
#[derive(Debug, Default, Deserialize)]
pub struct FormatPreviewReq {
    #[serde(default)]
    pub markdown: Option<String>,
    #[serde(default)]
    pub remote_revision_md: Option<String>,
}

/// Request body for `POST /product/stories/{sid}/redacted-preview` (OT-32.22).
#[derive(Debug, Default, Deserialize)]
pub struct RedactedPreviewReq {
    #[serde(default)]
    pub draft_md: Option<String>,
    #[serde(default)]
    pub custom_terms: Vec<String>,
}

/// Request body for `POST /product/stories/{sid}/terminology-check` (OT-32.20).
#[derive(Debug, Deserialize)]
pub struct TerminologyCheckReq {
    pub candidate_rewrite_md: String,
    #[serde(default)]
    pub original_draft_md: Option<String>,
    #[serde(default)]
    pub explicit_terms: Vec<String>,
}

/// Request body for `POST /product/stories/{sid}/release-notes-trace` (OT-32.24).
#[derive(Debug, Deserialize)]
pub struct ReleaseNotesTraceReq {
    pub release_notes_md: String,
    #[serde(default)]
    pub local_draft_md: Option<String>,
    #[serde(default)]
    pub remote_revision_md: Option<String>,
}
