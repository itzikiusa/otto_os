//! Cross-provider artifact provenance & substitution detection (OT-25.03).
//!
//! Models every built or promoted artifact uniformly across GitHub Actions and
//! Jenkins (`ArtifactProvenance`), traces promoted artifacts across pipelines
//! by cryptographic digest (`trace_artifact_provenance`), and flags any
//! substituted artifact bearing the same name with a mismatched or missing
//! digest. Also exposes `GET /jenkins/controllers/{id}/provenance?job=&number=`
//! (`ci:View`).

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::routing::get;
use axum::{Json, Router};
use chrono::DateTime;
use otto_core::redact::redact_data_text;
use otto_core::{Error, Id};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::builds::{self, BuildDetail, TestSummary};
use crate::controllers;
use crate::http::ApiResult;
use crate::JenkinsCtx;

/// CI provider that produced or promoted an artifact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProvenanceProvider {
    GithubActions,
    Jenkins,
}

impl ProvenanceProvider {
    pub fn label(self) -> &'static str {
        match self {
            Self::GithubActions => "GitHub Actions",
            Self::Jenkins => "Jenkins",
        }
    }
}

/// Pipeline role inferred for an artifact hop (used to order origin -> promote -> release -> deploy).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProvenanceStageRole {
    Build,
    Promote,
    Release,
    Deploy,
    Unknown,
}

impl ProvenanceStageRole {
    fn sort_rank(self) -> u8 {
        match self {
            Self::Build => 0,
            Self::Promote => 1,
            Self::Release => 2,
            Self::Deploy => 3,
            Self::Unknown => 4,
        }
    }
}

/// Sanitized build input / workflow parameter recorded on an artifact's build.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenanceInput {
    pub name: String,
    pub value: String,
    pub redacted: bool,
}

/// Compact test-suite summary attached to an artifact's producing build.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenanceTestSummary {
    pub passed: u64,
    pub failed: u64,
    pub skipped: u64,
    pub total: u64,
    /// `passed`, `failed`, `missing`, or `unknown`.
    pub status: String,
    pub source: String,
}

/// Unified artifact provenance record across GitHub Actions and Jenkins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactProvenance {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_id: Option<String>,
    pub artifact_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_path: Option<String>,
    /// Canonical lowercase `<algo>:<hex>` digest (e.g. `sha256:...`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    pub digest_verified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    pub provider: ProvenanceProvider,
    pub pipeline_id: String,
    pub repo_or_job: String,
    pub workflow_or_pipeline: String,
    pub run_id: String,
    pub run_number: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_attempt: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_commit_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_repo_url: Option<String>,
    #[serde(default)]
    pub build_inputs: Vec<ProvenanceInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_results: Option<ProvenanceTestSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub produced_at: Option<String>,
    pub stage_role: ProvenanceStageRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html_url: Option<String>,
}

/// Relationship of a hop in an [`ArtifactProvenanceChain`] to the origin build.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProvenanceHopRelation {
    Origin,
    PromotedMatch,
    RepublishedMatch,
}

/// One verified hop in a digest-matched promotion chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenanceHop {
    pub relation: ProvenanceHopRelation,
    pub provenance: ArtifactProvenance,
}

/// Kind of substitution or integrity anomaly detected on a same-name artifact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubstitutionKind {
    /// Same artifact name carried a different cryptographic digest.
    DigestMismatch,
    /// Same artifact name had no verifiable digest while the origin did.
    MissingDigest,
}

/// Alert emitted when an artifact bearing the same name is substituted or lacks
/// digest verification relative to the traced origin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactSubstitutionAlert {
    /// `critical` for digest mismatch, `warning` for missing digest.
    pub severity: String,
    pub kind: SubstitutionKind,
    pub artifact_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_digest: Option<String>,
    pub provider: ProvenanceProvider,
    pub repo_or_job: String,
    pub run_number: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_commit_sha: Option<String>,
    pub summary: String,
}

/// Overall provenance integrity verdict for a traced artifact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntegrityStatus {
    /// Digest matched cleanly across >= 2 pipelines/hops with 0 substitutions.
    VerifiedChain,
    /// At least one same-name artifact had a mismatched digest.
    Substituted,
    /// Origin or a same-name artifact lacked a verifiable cryptographic digest.
    UnverifiedDigest,
    /// Single digest-verified origin with no downstream promotions observed yet.
    SingleOrigin,
}

/// Full cross-provider provenance trace for one artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactProvenanceChain {
    pub target_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_digest: Option<String>,
    pub integrity_status: IntegrityStatus,
    pub origin: ArtifactProvenance,
    pub hops: Vec<ProvenanceHop>,
    pub substitutions: Vec<ArtifactSubstitutionAlert>,
    pub providers_crossed: Vec<ProvenanceProvider>,
    pub origin_source_verified: bool,
}

/// Normalize a raw artifact digest into canonical `<algo>:<lowercase-hex>`.
/// Accepts `sha256:<64 hex>`, bare 64-hex (assumed `sha256`), `sha512:<128 hex>`,
/// or `md5:<32 hex>`. Returns `None` for empty or malformed values.
pub fn normalize_digest(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((algo, hex_part)) = trimmed.split_once(':') {
        let algo_low = algo.trim().to_ascii_lowercase();
        let hex_clean = hex_part.trim().to_ascii_lowercase();
        let valid_len = match algo_low.as_str() {
            "sha256" => hex_clean.len() == 64,
            "sha512" => hex_clean.len() == 128,
            "sha1" => hex_clean.len() == 40,
            "md5" => hex_clean.len() == 32,
            _ => false,
        };
        if valid_len && hex_clean.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(format!("{algo_low}:{hex_clean}"));
        }
        return None;
    }
    let hex_clean = trimmed.to_ascii_lowercase();
    if hex_clean.len() == 64 && hex_clean.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(format!("sha256:{hex_clean}"));
    }
    None
}

/// Canonical filename used to detect same-name substitutions across paths
/// (e.g. `dist/app-linux.tar.gz` and `app-linux.tar.gz` both normalize to
/// `app-linux.tar.gz`).
pub fn canonical_artifact_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name).trim();
    base.to_ascii_lowercase()
}

/// Infer a stage/pipeline role from a job, workflow, or pipeline name.
pub fn infer_stage_role(name: &str) -> ProvenanceStageRole {
    let low = name.to_ascii_lowercase();
    if low.contains("deploy") || low.contains("rollout") || low.contains("prod") {
        ProvenanceStageRole::Deploy
    } else if low.contains("release") || low.contains("publish") {
        ProvenanceStageRole::Release
    } else if low.contains("promot") || low.contains("stage") || low.contains("staging") {
        ProvenanceStageRole::Promote
    } else if low.contains("build")
        || low.contains("compile")
        || low.contains("package")
        || low.contains("ci")
    {
        ProvenanceStageRole::Build
    } else {
        ProvenanceStageRole::Unknown
    }
}

/// Sanitize a build input name/value pair, redacting secrets unconditionally.
pub fn sanitize_input(name: &str, raw_value: Option<&str>, secret_flag: bool) -> ProvenanceInput {
    let low_name = name.to_ascii_lowercase();
    let sensitive_name = secret_flag
        || low_name.contains("password")
        || low_name.contains("secret")
        || low_name.contains("token")
        || low_name.contains("api_key")
        || low_name.contains("apikey")
        || low_name.contains("private_key")
        || low_name.contains("credential");
    if sensitive_name {
        return ProvenanceInput {
            name: name.to_string(),
            value: "••• (redacted)".into(),
            redacted: true,
        };
    }
    let raw = raw_value.unwrap_or_default();
    let red = redact_data_text(raw);
    ProvenanceInput {
        name: name.to_string(),
        value: red.value,
        redacted: !red.hits.is_empty(),
    }
}

fn value_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Extract unified [`ArtifactProvenance`] records for every archived artifact
/// of a Jenkins build.
pub fn provenance_from_jenkins_build(
    controller_id: &str,
    job: &str,
    build_url: Option<&str>,
    detail: &BuildDetail,
    tests: Option<&TestSummary>,
    extra_digests: &BTreeMap<String, String>,
) -> Vec<ArtifactProvenance> {
    let build_inputs: Vec<ProvenanceInput> = detail
        .parameters
        .iter()
        .map(|p| {
            let v = p.value.as_ref().map(value_to_string);
            sanitize_input(&p.name, v.as_deref(), p.secret)
        })
        .collect();

    // Check if a non-secret build parameter explicitly carries an artifact digest
    // (common in Jenkins promote/deploy pipelines, e.g. ARTIFACT_DIGEST / SHA256).
    let param_digest = detail.parameters.iter().find_map(|p| {
        if p.secret {
            return None;
        }
        let k = p.name.to_ascii_uppercase();
        if matches!(
            k.as_str(),
            "ARTIFACT_DIGEST" | "DIGEST" | "IMAGE_DIGEST" | "SHA256" | "ARTIFACT_SHA256"
        ) {
            p.value
                .as_ref()
                .map(value_to_string)
                .and_then(|s| normalize_digest(&s))
        } else {
            None
        }
    });

    let test_results = tests.map(|t| {
        let total = t.passed + t.failed + t.skipped;
        let status = if t.failed > 0 {
            "failed"
        } else if total == 0 {
            "missing"
        } else {
            "passed"
        };
        ProvenanceTestSummary {
            passed: t.passed,
            failed: t.failed,
            skipped: t.skipped,
            total,
            status: status.into(),
            source: "jenkins_junit".into(),
        }
    });

    let produced_at = (detail.summary.timestamp > 0).then(|| {
        let end_ms = detail.summary.timestamp + detail.summary.duration_ms.max(0);
        DateTime::from_timestamp_millis(end_ms)
            .map(|dt| dt.to_rfc3339())
            .unwrap_or_else(|| end_ms.to_string())
    });

    let stage_role = infer_stage_role(job);
    let single_artifact = detail.artifacts.len() == 1;

    detail
        .artifacts
        .iter()
        .map(|a| {
            let digest = extra_digests
                .get(&a.relative_path)
                .or_else(|| extra_digests.get(&a.file_name))
                .and_then(|d| normalize_digest(d))
                .or_else(|| single_artifact.then(|| param_digest.clone()).flatten());
            ArtifactProvenance {
                artifact_id: Some(format!("{}:{}", detail.summary.number, a.relative_path)),
                artifact_name: a.file_name.clone(),
                artifact_path: Some(a.relative_path.clone()),
                digest_verified: digest.is_some(),
                digest,
                size_bytes: None,
                provider: ProvenanceProvider::Jenkins,
                pipeline_id: controller_id.to_string(),
                repo_or_job: job.to_string(),
                workflow_or_pipeline: if detail.display_name.is_empty() {
                    job.to_string()
                } else {
                    detail.display_name.clone()
                },
                run_id: detail.summary.number.to_string(),
                run_number: detail.summary.number,
                run_attempt: None,
                source_commit_sha: detail.revision.clone(),
                source_branch: detail.branch.as_deref().map(|b| {
                    b.strip_prefix("refs/remotes/origin/")
                        .unwrap_or(b)
                        .to_string()
                }),
                source_repo_url: None,
                build_inputs: build_inputs.clone(),
                test_results: test_results.clone(),
                produced_at: produced_at.clone(),
                stage_role,
                html_url: build_url.map(str::to_string),
            }
        })
        .collect()
}

fn record_identity(r: &ArtifactProvenance) -> String {
    format!(
        "{:?}|{}|{}|{}|{}|{}|{}|{}",
        r.provider,
        r.pipeline_id,
        r.repo_or_job,
        r.run_id,
        r.run_attempt.map(|a| a.to_string()).unwrap_or_default(),
        r.artifact_id.as_deref().unwrap_or(""),
        canonical_artifact_name(&r.artifact_name),
        r.digest.as_deref().unwrap_or("")
    )
}

fn produced_sort_key(r: &ArtifactProvenance) -> (u8, String, u64) {
    (
        r.stage_role.sort_rank(),
        r.produced_at
            .clone()
            .unwrap_or_else(|| "9999-12-31T23:59:59Z".into()),
        r.run_number,
    )
}

fn short_digest(d: &str) -> String {
    if d.len() <= 19 {
        d.to_string()
    } else {
        format!("{}…", &d[..19])
    }
}

fn norm_repo_url(url: &str) -> String {
    crate::replay::normalize_remote(url)
}

/// Determine whether `item` belongs to the same source or promotion lineage as
/// `hops` (so unrelated repositories producing a same-name artifact such as
/// `app.zip` at different revisions are never flagged as substitutions; OT-25.03).
fn is_related_for_substitution(
    hops: &[ProvenanceHop],
    canonical_digest: Option<&str>,
    item: &ArtifactProvenance,
) -> bool {
    let item_repo_norm = item.source_repo_url.as_deref().map(norm_repo_url);
    let item_sha = item
        .source_commit_sha
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    // Explicit conflict: both records carry distinct source repo URLs and distinct SHAs,
    // with no build-input reference linking them.
    let links_via_inputs = item.build_inputs.iter().any(|inp| {
        let val = inp.value.trim();
        if val.is_empty() {
            return false;
        }
        if canonical_digest.is_some_and(|d| val.eq_ignore_ascii_case(d)) {
            return true;
        }
        hops.iter().any(|h| {
            let hp = &h.provenance;
            hp.source_commit_sha
                .as_deref()
                .filter(|s| s.len() >= 7)
                .is_some_and(|s| val.contains(s))
                || (!hp.repo_or_job.is_empty() && val.contains(&hp.repo_or_job))
        })
    });
    if links_via_inputs {
        return true;
    }

    for hop in hops {
        let hp = &hop.provenance;
        let hop_sha = hp
            .source_commit_sha
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        // 1. Exact same source revision.
        if let (Some(a), Some(b)) = (item_sha, hop_sha) {
            if a.eq_ignore_ascii_case(b) {
                return true;
            }
        }
        // 2. Normalized source repository URL matches (or conflicts).
        let hop_repo_norm = hp.source_repo_url.as_deref().map(norm_repo_url);
        if let (Some(a), Some(b)) = (&item_repo_norm, &hop_repo_norm) {
            if a == b {
                return true;
            }
            // Both identify different repos and didn't match SHA or inputs → unrelated.
            continue;
        }
        // 3. Same provider & same repo/job.
        if item.provider == hp.provider && item.repo_or_job == hp.repo_or_job {
            return true;
        }
        // 4. Same Jenkins controller where one/both are promote/release/deploy stages
        //    operating on the same artifact family (without conflicting repo URLs).
        if item.provider == ProvenanceProvider::Jenkins
            && hp.provider == ProvenanceProvider::Jenkins
            && item.pipeline_id == hp.pipeline_id
            && (matches!(
                item.stage_role,
                ProvenanceStageRole::Promote
                    | ProvenanceStageRole::Release
                    | ProvenanceStageRole::Deploy
            ) || matches!(
                hp.stage_role,
                ProvenanceStageRole::Promote
                    | ProvenanceStageRole::Release
                    | ProvenanceStageRole::Deploy
            ))
        {
            return true;
        }
    }

    false
}

/// Trace a target artifact across a pool of provenance records from one or
/// more providers/pipelines:
/// 1. Follows matching digests across pipelines to build the chronological
///    `Origin -> PromotedMatch` chain back to exact source commit, inputs, and
///    test results.
/// 2. Flags any *related* record (shared source commit, repo, or promotion
///    pipeline linkage) bearing the same canonical artifact name whose digest
///    differs from the canonical digest (`DigestMismatch`, critical) or lacks
///    a digest (`MissingDigest`, warning). Unrelated repositories producing
///    same-name artifacts at different revisions are ignored (OT-25.03).
pub fn trace_artifact_provenance(
    target: &ArtifactProvenance,
    records: &[ArtifactProvenance],
) -> ArtifactProvenanceChain {
    let mut all: Vec<ArtifactProvenance> = Vec::with_capacity(records.len() + 1);
    let mut seen: HashSet<String> = HashSet::new();
    for item in std::iter::once(target).chain(records.iter()) {
        let mut norm = item.clone();
        norm.digest = item.digest.as_deref().and_then(normalize_digest);
        norm.digest_verified = norm.digest.is_some();
        if seen.insert(record_identity(&norm)) {
            all.push(norm);
        }
    }

    let target_canon_name = canonical_artifact_name(&target.artifact_name);
    let target_digest = target.digest.as_deref().and_then(normalize_digest);

    // Collect all digest-matching records (across providers & pipelines).
    let mut digest_matches: Vec<ArtifactProvenance> = if let Some(ref td) = target_digest {
        all.iter()
            .filter(|r| r.digest.as_deref() == Some(td.as_str()))
            .cloned()
            .collect()
    } else {
        vec![all[0].clone()]
    };
    digest_matches.sort_by_key(produced_sort_key);

    let origin = digest_matches
        .first()
        .cloned()
        .unwrap_or_else(|| all[0].clone());
    let canonical_digest = origin.digest.clone();

    let mut hops: Vec<ProvenanceHop> = Vec::with_capacity(digest_matches.len());
    let mut providers_crossed: Vec<ProvenanceProvider> = Vec::new();
    for (idx, item) in digest_matches.into_iter().enumerate() {
        if !providers_crossed.contains(&item.provider) {
            providers_crossed.push(item.provider);
        }
        let relation = if idx == 0 {
            ProvenanceHopRelation::Origin
        } else if item.provider != origin.provider || item.repo_or_job != origin.repo_or_job {
            ProvenanceHopRelation::PromotedMatch
        } else {
            ProvenanceHopRelation::RepublishedMatch
        };
        hops.push(ProvenanceHop {
            relation,
            provenance: item,
        });
    }

    // Detect substituted or unverified artifacts bearing the same canonical name
    // within related promotions (same source commit, repo, or pipeline linkage).
    let mut substitutions: Vec<ArtifactSubstitutionAlert> = Vec::new();
    for item in &all {
        if canonical_artifact_name(&item.artifact_name) != target_canon_name {
            continue;
        }
        if !is_related_for_substitution(&hops, canonical_digest.as_deref(), item) {
            continue;
        }
        match (&canonical_digest, &item.digest) {
            (Some(expected), Some(actual)) if actual != expected => {
                substitutions.push(ArtifactSubstitutionAlert {
                    severity: "critical".into(),
                    kind: SubstitutionKind::DigestMismatch,
                    artifact_name: item.artifact_name.clone(),
                    expected_digest: Some(expected.clone()),
                    actual_digest: Some(actual.clone()),
                    provider: item.provider,
                    repo_or_job: item.repo_or_job.clone(),
                    run_number: item.run_number,
                    source_commit_sha: item.source_commit_sha.clone(),
                    summary: format!(
                        "Substituted artifact “{}” in {} {} #{}: digest {} does not match origin {} from {} {} #{}.",
                        item.artifact_name,
                        item.provider.label(),
                        item.repo_or_job,
                        item.run_number,
                        short_digest(actual),
                        short_digest(expected),
                        origin.provider.label(),
                        origin.repo_or_job,
                        origin.run_number
                    ),
                });
            }
            (Some(expected), None) => {
                substitutions.push(ArtifactSubstitutionAlert {
                    severity: "warning".into(),
                    kind: SubstitutionKind::MissingDigest,
                    artifact_name: item.artifact_name.clone(),
                    expected_digest: Some(expected.clone()),
                    actual_digest: None,
                    provider: item.provider,
                    repo_or_job: item.repo_or_job.clone(),
                    run_number: item.run_number,
                    source_commit_sha: item.source_commit_sha.clone(),
                    summary: format!(
                        "Artifact “{}” in {} {} #{} carries no digest and cannot be verified against origin {}.",
                        item.artifact_name,
                        item.provider.label(),
                        item.repo_or_job,
                        item.run_number,
                        short_digest(expected)
                    ),
                });
            }
            _ => {}
        }
    }

    let has_mismatch = substitutions
        .iter()
        .any(|s| s.kind == SubstitutionKind::DigestMismatch);
    let integrity_status = if has_mismatch {
        IntegrityStatus::Substituted
    } else if canonical_digest.is_none() || !substitutions.is_empty() {
        IntegrityStatus::UnverifiedDigest
    } else if hops.len() >= 2 {
        IntegrityStatus::VerifiedChain
    } else {
        IntegrityStatus::SingleOrigin
    };

    let origin_source_verified = origin
        .source_commit_sha
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
        && origin
            .test_results
            .as_ref()
            .is_some_and(|t| t.failed == 0 && t.total > 0);

    ArtifactProvenanceChain {
        target_name: target.artifact_name.clone(),
        canonical_digest,
        integrity_status,
        origin,
        hops,
        substitutions,
        providers_crossed,
        origin_source_verified,
    }
}

// ---------------------------------------------------------------------------
// Jenkins HTTP route: GET /jenkins/controllers/{id}/provenance?job=&number=
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct JenkinsProvenanceResp {
    pub job: String,
    pub number: u64,
    pub artifacts: Vec<ArtifactProvenance>,
}

#[derive(Deserialize)]
struct ProvenanceQ {
    job: String,
    number: u64,
}

pub fn router() -> Router<Arc<dyn JenkinsCtx>> {
    Router::new().route(
        "/jenkins/controllers/{id}/provenance",
        get(provenance_handler),
    )
}

async fn provenance_handler(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
    Query(q): Query<ProvenanceQ>,
) -> ApiResult<Json<JenkinsProvenanceResp>> {
    let ctrl = controllers::get(&ctx.pool(), &id).await?;
    let client = controllers::client_for(ctx.as_ref(), &ctrl).await?;
    let (detail, tests) = tokio::join!(
        builds::build_detail(&client, &q.job, q.number),
        builds::test_summary(&client, &q.job, q.number),
    );
    let detail = detail.map_err(Error::from)?;
    let tests = tests.ok().flatten();
    let build_url = format!(
        "{}/{}{}/",
        ctrl.url.trim_end_matches('/'),
        crate::client::job_path(&q.job),
        q.number
    );
    let artifacts = provenance_from_jenkins_build(
        &ctrl.id,
        &q.job,
        Some(&build_url),
        &detail,
        tests.as_ref(),
        &BTreeMap::new(),
    );
    Ok(Json(JenkinsProvenanceResp {
        job: q.job,
        number: q.number,
        artifacts,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builds::{Artifact, BuildParam, BuildSummary};

    const DIGEST_A: &str =
        "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const DIGEST_B: &str =
        "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    #[test]
    fn follows_promoted_artifact_across_two_providers_and_flags_same_name_substitution() {
        // Pipeline 1: GitHub Actions build produces `service-linux-amd64.tar.gz` with DIGEST_A.
        let gha_build = ArtifactProvenance {
            artifact_id: Some("1001".into()),
            artifact_name: "service-linux-amd64.tar.gz".into(),
            artifact_path: Some("dist/service-linux-amd64.tar.gz".into()),
            digest: Some(DIGEST_A.into()),
            digest_verified: true,
            size_bytes: Some(4_200_000),
            provider: ProvenanceProvider::GithubActions,
            pipeline_id: "gha-1".into(),
            repo_or_job: "acme/api".into(),
            workflow_or_pipeline: "Build & Test".into(),
            run_id: "9001".into(),
            run_number: 42,
            run_attempt: Some(1),
            source_commit_sha: Some("9f2c1b0e4a8d7f6c5b3a2e1d0f9c8b7a6e5d4c3b".into()),
            source_branch: Some("main".into()),
            source_repo_url: Some("https://github.com/acme/api".into()),
            build_inputs: vec![
                sanitize_input("release_channel", Some("stable"), false),
                sanitize_input("signing_token", Some("ghp_1234567890"), false),
            ],
            test_results: Some(ProvenanceTestSummary {
                passed: 142,
                failed: 0,
                skipped: 2,
                total: 144,
                status: "passed".into(),
                source: "gha_jobs".into(),
            }),
            produced_at: Some("2026-04-01T10:00:00Z".into()),
            stage_role: ProvenanceStageRole::Build,
            html_url: Some("https://github.com/acme/api/actions/runs/9001".into()),
        };

        // Pipeline 2: Jenkins promotes the exact same digest DIGEST_A.
        let jenkins_promote = ArtifactProvenance {
            artifact_id: Some("18:release/service-linux-amd64.tar.gz".into()),
            artifact_name: "service-linux-amd64.tar.gz".into(),
            artifact_path: Some("release/service-linux-amd64.tar.gz".into()),
            digest: Some(DIGEST_A.into()),
            digest_verified: true,
            size_bytes: Some(4_200_000),
            provider: ProvenanceProvider::Jenkins,
            pipeline_id: "jk-prod".into(),
            repo_or_job: "release/promote-api".into(),
            workflow_or_pipeline: "promote-api #18".into(),
            run_id: "18".into(),
            run_number: 18,
            run_attempt: None,
            source_commit_sha: Some("9f2c1b0e4a8d7f6c5b3a2e1d0f9c8b7a6e5d4c3b".into()),
            source_branch: Some("main".into()),
            source_repo_url: None,
            build_inputs: vec![sanitize_input("TARGET_ENV", Some("staging"), false)],
            test_results: Some(ProvenanceTestSummary {
                passed: 18,
                failed: 0,
                skipped: 0,
                total: 18,
                status: "passed".into(),
                source: "jenkins_junit".into(),
            }),
            produced_at: Some("2026-04-01T10:15:00Z".into()),
            stage_role: ProvenanceStageRole::Promote,
            html_url: None,
        };

        // Verified 2-pipeline chain before any substitution exists.
        let clean_chain =
            trace_artifact_provenance(&jenkins_promote, std::slice::from_ref(&gha_build));
        assert_eq!(clean_chain.integrity_status, IntegrityStatus::VerifiedChain);
        assert_eq!(clean_chain.hops.len(), 2);
        assert_eq!(clean_chain.hops[0].relation, ProvenanceHopRelation::Origin);
        assert_eq!(
            clean_chain.hops[0].provenance.provider,
            ProvenanceProvider::GithubActions
        );
        assert_eq!(
            clean_chain.hops[1].relation,
            ProvenanceHopRelation::PromotedMatch
        );
        assert_eq!(
            clean_chain.hops[1].provenance.provider,
            ProvenanceProvider::Jenkins
        );
        assert_eq!(
            clean_chain.providers_crossed,
            vec![
                ProvenanceProvider::GithubActions,
                ProvenanceProvider::Jenkins
            ]
        );
        assert!(clean_chain.origin_source_verified);
        assert!(clean_chain.substitutions.is_empty());

        // Now a substituted artifact bearing the SAME name arrives with DIGEST_B!
        let substituted = ArtifactProvenance {
            artifact_id: Some("19:deploy/service-linux-amd64.tar.gz".into()),
            artifact_name: "service-linux-amd64.tar.gz".into(),
            artifact_path: Some("deploy/service-linux-amd64.tar.gz".into()),
            digest: Some(DIGEST_B.into()),
            digest_verified: true,
            size_bytes: Some(4_201_024),
            provider: ProvenanceProvider::Jenkins,
            pipeline_id: "jk-prod".into(),
            repo_or_job: "deploy/prod-api".into(),
            workflow_or_pipeline: "prod-api #19".into(),
            run_id: "19".into(),
            run_number: 19,
            run_attempt: None,
            source_commit_sha: Some("1111111111111111111111111111111111111111".into()),
            source_branch: Some("hotfix".into()),
            source_repo_url: None,
            build_inputs: vec![],
            test_results: None,
            produced_at: Some("2026-04-01T10:30:00Z".into()),
            stage_role: ProvenanceStageRole::Deploy,
            html_url: None,
        };

        let flagged = trace_artifact_provenance(&jenkins_promote, &[gha_build, substituted]);
        assert_eq!(flagged.integrity_status, IntegrityStatus::Substituted);
        assert_eq!(flagged.hops.len(), 2);
        assert_eq!(flagged.substitutions.len(), 1);
        assert_eq!(flagged.substitutions[0].severity, "critical");
        assert_eq!(
            flagged.substitutions[0].kind,
            SubstitutionKind::DigestMismatch
        );
        assert_eq!(
            flagged.substitutions[0].expected_digest.as_deref(),
            Some(DIGEST_A)
        );
        assert_eq!(
            flagged.substitutions[0].actual_digest.as_deref(),
            Some(DIGEST_B)
        );
        assert!(flagged.substitutions[0]
            .summary
            .contains("Substituted artifact"));
    }

    #[test]
    fn jenkins_provenance_redacts_secrets_and_attaches_commit_inputs_tests_and_digest() {
        let detail = BuildDetail {
            summary: BuildSummary {
                number: 77,
                result: Some("SUCCESS".into()),
                building: false,
                timestamp: 1_700_000_000_000,
                duration_ms: 12_500,
            },
            display_name: "#77 - release/2.4.0".into(),
            estimated_duration_ms: 12_000,
            causes: vec!["Started by user alice".into()],
            parameters: vec![
                BuildParam {
                    name: "ENV".into(),
                    value: Some(Value::String("staging".into())),
                    secret: false,
                },
                BuildParam {
                    name: "DEPLOY_PASSWORD".into(),
                    value: None,
                    secret: true,
                },
                BuildParam {
                    name: "ARTIFACT_DIGEST".into(),
                    value: Some(Value::String(
                        "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".into(),
                    )),
                    secret: false,
                },
            ],
            revision: Some("abcdef1234567890abcdef1234567890abcdef12".into()),
            branch: Some("refs/remotes/origin/release/2.4.0".into()),
            changes: vec![],
            artifacts: vec![Artifact {
                file_name: "service-linux-amd64.tar.gz".into(),
                relative_path: "dist/service-linux-amd64.tar.gz".into(),
            }],
            extras_loaded: true,
        };
        let tests = TestSummary {
            passed: 58,
            failed: 0,
            skipped: 1,
            failures: vec![],
            failures_loaded: true,
            next_suite_offset: None,
            truncated: false,
        };

        let items = provenance_from_jenkins_build(
            "jk-1",
            "team/promote-service",
            Some("https://jenkins.example/job/team/job/promote-service/77/"),
            &detail,
            Some(&tests),
            &BTreeMap::new(),
        );
        assert_eq!(items.len(), 1);
        let p = &items[0];
        assert_eq!(p.provider, ProvenanceProvider::Jenkins);
        assert_eq!(p.digest.as_deref(), Some(DIGEST_A));
        assert!(p.digest_verified);
        assert_eq!(p.source_branch.as_deref(), Some("release/2.4.0"));
        assert_eq!(
            p.source_commit_sha.as_deref(),
            Some("abcdef1234567890abcdef1234567890abcdef12")
        );
        assert_eq!(p.stage_role, ProvenanceStageRole::Promote);
        assert_eq!(p.build_inputs.len(), 3);
        assert!(p.build_inputs[1].redacted);
        assert_eq!(p.build_inputs[1].value, "••• (redacted)");
        let tr = p.test_results.as_ref().expect("test results");
        assert_eq!(tr.passed, 58);
        assert_eq!(tr.failed, 0);
        assert_eq!(tr.status, "passed");
    }

    #[test]
    fn ignores_unrelated_repos_with_same_artifact_name_at_different_revisions() {
        let repo_a = ArtifactProvenance {
            artifact_id: Some("501".into()),
            artifact_name: "app.zip".into(),
            artifact_path: None,
            digest: Some(DIGEST_A.into()),
            digest_verified: true,
            size_bytes: Some(1024),
            provider: ProvenanceProvider::GithubActions,
            pipeline_id: "gha-1".into(),
            repo_or_job: "acme/payments".into(),
            workflow_or_pipeline: "CI".into(),
            run_id: "101".into(),
            run_number: 1,
            run_attempt: Some(1),
            source_commit_sha: Some("1111111111111111111111111111111111111111".into()),
            source_branch: Some("main".into()),
            source_repo_url: Some("https://github.com/acme/payments".into()),
            build_inputs: vec![],
            test_results: None,
            produced_at: Some("2026-04-01T10:00:00Z".into()),
            stage_role: ProvenanceStageRole::Build,
            html_url: None,
        };
        let repo_b = ArtifactProvenance {
            artifact_id: Some("502".into()),
            artifact_name: "app.zip".into(),
            artifact_path: None,
            digest: Some(DIGEST_B.into()),
            digest_verified: true,
            size_bytes: Some(2048),
            provider: ProvenanceProvider::GithubActions,
            pipeline_id: "gha-1".into(),
            repo_or_job: "other/docs".into(),
            workflow_or_pipeline: "CI".into(),
            run_id: "202".into(),
            run_number: 2,
            run_attempt: Some(1),
            source_commit_sha: Some("2222222222222222222222222222222222222222".into()),
            source_branch: Some("main".into()),
            source_repo_url: Some("https://github.com/other/docs".into()),
            build_inputs: vec![],
            test_results: None,
            produced_at: Some("2026-04-01T10:05:00Z".into()),
            stage_role: ProvenanceStageRole::Build,
            html_url: None,
        };
        let chain = trace_artifact_provenance(&repo_b, std::slice::from_ref(&repo_a));
        assert_eq!(chain.integrity_status, IntegrityStatus::SingleOrigin);
        assert!(chain.substitutions.is_empty());
    }
}
