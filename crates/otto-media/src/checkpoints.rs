//! Verified stage checkpoints for multi-stage 3D & TTS media pipelines
//! (OT-34.03).
//!
//! Each pipeline stage (`generate`, `gameready`, `rig`, `animate`, and TTS
//! synthesis) is keyed by a deterministic SHA-256 `input_hash` over its
//! canonical parameters and upstream output SHA-256. After a stage finishes
//! and passes validation, its bytes are stored content-addressed under
//! `<data_dir>/media/checkpoints/blobs/<sha256>.<ext>` and recorded in both
//! the per-job ledger (`jobs/<job_id>.json`) and a workspace-scoped cache
//! index (`index/<workspace_id>.json`), alongside any remote `provider_job_id`.
//!
//! When a job is interrupted (e.g. during export after remote generation
//! completes) or retried with partially changed inputs:
//!   - [`CheckpointStore::reconcile_provider_job`] attaches a completed remote
//!     provider job ID and its verified output to the stage ledger;
//!   - [`CheckpointStore::plan_resume`] verifies every cached intermediate
//!     against its stored SHA-256 and byte length, reusing valid stages and
//!     invalidating ONLY stages whose inputs (or upstream outputs) changed.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use otto_core::{Error, Id, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::types::TtsVisemeTimeline;

/// Compute lowercase hex SHA-256 digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Canonicalize a JSON value with lexicographically sorted object keys so
/// semantically identical parameter objects always produce the same hash.
pub fn canonicalize_json(v: &Value) -> Value {
    match v {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = serde_json::Map::with_capacity(map.len());
            for k in keys {
                out.insert(k.clone(), canonicalize_json(&map[k]));
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(canonicalize_json).collect()),
        other => other.clone(),
    }
}

/// Canonical inputs determining whether a 3D pipeline stage checkpoint is valid.
#[derive(Debug, Clone)]
pub struct StageHashInput<'a> {
    pub stage: &'a str,
    pub provider_id: &'a str,
    pub prompt: Option<&'a str>,
    pub image_sha256: Option<&'a str>,
    pub source_mesh_sha256: Option<&'a str>,
    pub output_format: &'a str,
    pub preset: Option<&'a str>,
    pub poly_budget: Option<u32>,
    pub seed: Option<i64>,
    pub params: &'a Value,
}

/// Deterministic SHA-256 of a 3D pipeline stage's canonical inputs.
pub fn compute_3d_stage_input_hash(input: &StageHashInput<'_>) -> String {
    let payload = json!({
        "v": 1,
        "stage": input.stage,
        "provider_id": input.provider_id,
        "prompt": input.prompt,
        "image_sha256": input.image_sha256,
        "source_mesh_sha256": input.source_mesh_sha256,
        "output_format": input.output_format,
        "preset": input.preset,
        "poly_budget": input.poly_budget,
        "seed": input.seed,
        "params": canonicalize_json(input.params),
    });
    let bytes = serde_json::to_vec(&payload).unwrap_or_default();
    sha256_hex(&bytes)
}

/// Canonical inputs for a TTS synthesis stage checkpoint.
#[derive(Debug, Clone)]
pub struct TtsStageHashInput<'a> {
    pub provider_id: &'a str,
    pub voice_id: &'a str,
    pub text: &'a str,
    pub speed: f32,
    pub format: &'a str,
    pub model: Option<&'a str>,
    pub voice_settings: Option<&'a Value>,
}

/// Deterministic SHA-256 of a TTS synthesis stage's canonical inputs.
pub fn compute_tts_stage_input_hash(input: &TtsStageHashInput<'_>) -> String {
    let speed_millis = (f64::from(input.speed) * 1000.0).round() as i64;
    let payload = json!({
        "v": 1,
        "stage": "tts_synthesize",
        "provider_id": input.provider_id,
        "voice_id": input.voice_id,
        "text": input.text,
        "speed_millis": speed_millis,
        "format": input.format,
        "model": input.model,
        "voice_settings": input.voice_settings.map(canonicalize_json),
    });
    let bytes = serde_json::to_vec(&payload).unwrap_or_default();
    sha256_hex(&bytes)
}

/// Extract a remote provider job/task ID from a provider manifest, if present.
pub fn extract_provider_job_id(manifest: Option<&Value>) -> Option<String> {
    let obj = manifest?.as_object()?;
    for key in [
        "provider_job_id",
        "remote_job_id",
        "task_id",
        "external_job_id",
    ] {
        if let Some(s) = obj
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(s.to_string());
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Persisted checkpoint records
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StageCheckpoint {
    pub stage: String,
    pub input_hash: String,
    pub output_sha256: String,
    pub output_bytes_len: u64,
    pub output_format: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_id: Option<Id>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<Id>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_job_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest: Option<Value>,
    pub verified_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct JobCheckpointLedger {
    pub job_id: Id,
    pub workspace_id: Id,
    pub provider_id: Id,
    #[serde(default)]
    pub initial_stages: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_job_id: Option<String>,
    #[serde(default)]
    pub stages: BTreeMap<String, StageCheckpoint>,
    #[serde(default)]
    pub resumed_from_job_id: Option<Id>,
    #[serde(default)]
    pub reused_stages: Vec<String>,
    /// Effective stage params (including preset-derived defaults) captured at initial run
    /// so resume computes the exact same input_hash without re-invoking the provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_params: Option<Value>,
    /// SHA-256 of the original image input (for image-to-3D jobs), persisted so resume
    /// restores the exact image identity and input_hash.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_image_sha256: Option<String>,
    /// Content-addressed blob filename storing the original image bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_image_cache_file: Option<String>,
    /// MIME type of the original input image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_image_mime: Option<String>,
    /// Requested workspace-relative export destination captured at job creation,
    /// retained independently of whether export has succeeded yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_export_path: Option<String>,
    pub updated_at: DateTime<Utc>,
}

impl JobCheckpointLedger {
    pub fn new(job_id: Id, workspace_id: Id, provider_id: Id) -> Self {
        Self {
            job_id,
            workspace_id,
            provider_id,
            initial_stages: Vec::new(),
            provider_job_id: None,
            stages: BTreeMap::new(),
            resumed_from_job_id: None,
            reused_stages: Vec::new(),
            effective_params: None,
            input_image_sha256: None,
            input_image_cache_file: None,
            input_image_mime: None,
            requested_export_path: None,
            updated_at: Utc::now(),
        }
    }

    /// Compact JSON summary safe to embed inside `media_3d_jobs.manifest_json`.
    pub fn summary_value(&self) -> Value {
        let mut stage_map = serde_json::Map::new();
        for (stage, cp) in &self.stages {
            stage_map.insert(
                stage.clone(),
                json!({
                    "input_hash": cp.input_hash,
                    "output_sha256": cp.output_sha256,
                    "output_bytes_len": cp.output_bytes_len,
                    "artifact_id": cp.artifact_id,
                    "version_id": cp.version_id,
                    "provider_job_id": cp.provider_job_id,
                    "verified_at": cp.verified_at,
                }),
            );
        }
        json!({
            "initial_stages": self.initial_stages,
            "provider_job_id": self.provider_job_id,
            "resumed_from_job_id": self.resumed_from_job_id,
            "reused_stages": self.reused_stages,
            "requested_export_path": self.requested_export_path,
            "stages": Value::Object(stage_map),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TtsStageCheckpoint {
    pub input_hash: String,
    pub output_sha256: String,
    pub output_bytes_len: u64,
    pub format: String,
    pub mime: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visemes: Option<TtsVisemeTimeline>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_job_id: Option<String>,
    pub cache_file: String,
    pub verified_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct WorkspaceCheckpointIndex {
    /// `"{stage}:{input_hash}"` -> verified checkpoint.
    #[serde(default)]
    by_stage_input: HashMap<String, StageCheckpoint>,
    /// `provider_job_id` -> verified checkpoint.
    #[serde(default)]
    by_provider_job: HashMap<String, StageCheckpoint>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct WorkspaceTtsIndex {
    #[serde(default)]
    by_input_hash: HashMap<String, TtsStageCheckpoint>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum StageResumeDecision {
    ReuseVerified {
        stage: String,
        checkpoint: Box<StageCheckpoint>,
    },
    Run {
        stage: String,
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResumePlan {
    pub decisions: Vec<StageResumeDecision>,
    pub reused_stages: Vec<String>,
    pub rerun_stages: Vec<String>,
}

// ---------------------------------------------------------------------------
// API DTOs
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct ReconcileProviderJobReq {
    pub provider_job_id: String,
    /// Pipeline stage completed remotely (default: `"generate"`).
    #[serde(default)]
    pub stage: Option<String>,
    #[serde(default)]
    pub output_format: Option<String>,
    #[serde(default)]
    pub output_b64: Option<String>,
    #[serde(default)]
    pub artifact_id: Option<Id>,
    #[serde(default)]
    pub version_id: Option<Id>,
    #[serde(default)]
    pub manifest: Option<Value>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ResumeMedia3dJobReq {
    /// Optional reconciled remote provider job ID to reuse for the first stage.
    #[serde(default)]
    pub provider_job_id: Option<String>,
    /// Optional updated inputs — changing any of these invalidates only affected stages.
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub poly_budget: Option<u32>,
    #[serde(default)]
    pub seed: Option<i64>,
    #[serde(default)]
    pub params: Option<Value>,
    #[serde(default)]
    pub then_stages: Option<Vec<String>>,
    #[serde(default)]
    pub export_relative_path: Option<String>,
    #[serde(default)]
    pub auto_save_artifact: Option<bool>,
}

// ---------------------------------------------------------------------------
// CheckpointStore
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct CheckpointStore {
    root: PathBuf,
}

fn safe_segment(s: &str, label: &str) -> Result<()> {
    if s.is_empty() || s.contains('/') || s.contains('\\') || s.contains("..") || s.contains('\0') {
        return Err(Error::Invalid(format!("invalid {label} '{s}'")));
    }
    Ok(())
}

impl CheckpointStore {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            root: data_dir.join("media").join("checkpoints"),
        }
    }

    fn blobs_dir(&self) -> PathBuf {
        self.root.join("blobs")
    }

    fn jobs_dir(&self) -> PathBuf {
        self.root.join("jobs")
    }

    fn index_dir(&self) -> PathBuf {
        self.root.join("index")
    }

    fn tts_dir(&self) -> PathBuf {
        self.root.join("tts")
    }

    fn job_ledger_path(&self, job_id: &str) -> Result<PathBuf> {
        safe_segment(job_id, "job_id")?;
        Ok(self.jobs_dir().join(format!("{job_id}.json")))
    }

    fn ws_index_path(&self, workspace_id: &str) -> Result<PathBuf> {
        safe_segment(workspace_id, "workspace_id")?;
        Ok(self.index_dir().join(format!("{workspace_id}.json")))
    }

    fn ws_tts_index_path(&self, workspace_id: &str) -> Result<PathBuf> {
        safe_segment(workspace_id, "workspace_id")?;
        Ok(self.tts_dir().join(format!("{workspace_id}.json")))
    }

    async fn atomic_write(&self, path: &Path, bytes: &[u8]) -> Result<()> {
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| Error::Internal(format!("create checkpoint dir: {e}")))?;
        }
        let tmp = path.with_extension(format!("tmp.{}", otto_core::new_id()));
        tokio::fs::write(&tmp, bytes)
            .await
            .map_err(|e| Error::Internal(format!("write checkpoint file: {e}")))?;
        tokio::fs::rename(&tmp, path)
            .await
            .map_err(|e| Error::Internal(format!("rename checkpoint file: {e}")))?;
        Ok(())
    }

    /// Store intermediate output bytes content-addressed by SHA-256 and return
    /// `(output_sha256, cache_file_name)`.
    pub async fn store_blob(&self, bytes: &[u8], ext: &str) -> Result<(String, String)> {
        let sha = sha256_hex(bytes);
        let clean_ext: String = ext
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(12)
            .collect();
        let ext = if clean_ext.is_empty() {
            "bin"
        } else {
            clean_ext.as_str()
        };
        let file_name = format!("{sha}.{ext}");
        let path = self.blobs_dir().join(&file_name);
        if !tokio::fs::try_exists(&path).await.unwrap_or(false) {
            self.atomic_write(&path, bytes).await?;
        }
        Ok((sha, file_name))
    }

    /// Read and cryptographically verify a checkpoint's intermediate bytes.
    /// Returns `None` if missing, truncated, or SHA-256 mismatches.
    pub async fn load_verified_blob(&self, cp: &StageCheckpoint) -> Option<Vec<u8>> {
        let file = cp.cache_file.as_deref()?;
        if safe_segment(file, "cache_file").is_err() {
            return None;
        }
        let path = self.blobs_dir().join(file);
        let bytes = tokio::fs::read(&path).await.ok()?;
        if bytes.len() as u64 != cp.output_bytes_len {
            return None;
        }
        if sha256_hex(&bytes) != cp.output_sha256 {
            return None;
        }
        Some(bytes)
    }

    /// Read and cryptographically verify an arbitrary cached blob by filename and SHA-256.
    pub async fn load_blob_by_file_and_sha(
        &self,
        cache_file: &str,
        expected_sha: &str,
    ) -> Option<Vec<u8>> {
        if safe_segment(cache_file, "cache_file").is_err() {
            return None;
        }
        let path = self.blobs_dir().join(cache_file);
        let bytes = tokio::fs::read(&path).await.ok()?;
        if sha256_hex(&bytes) != expected_sha {
            return None;
        }
        Some(bytes)
    }

    pub async fn load_job_ledger(&self, job_id: &str) -> Result<Option<JobCheckpointLedger>> {
        let path = self.job_ledger_path(job_id)?;
        match tokio::fs::read(&path).await {
            Ok(bytes) => {
                let ledger = serde_json::from_slice(&bytes)
                    .map_err(|e| Error::Internal(format!("parse job ledger {job_id}: {e}")))?;
                Ok(Some(ledger))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(Error::Internal(format!("read job ledger {job_id}: {e}"))),
        }
    }

    pub async fn save_job_ledger(&self, ledger: &JobCheckpointLedger) -> Result<()> {
        let path = self.job_ledger_path(&ledger.job_id)?;
        let bytes = serde_json::to_vec_pretty(ledger)
            .map_err(|e| Error::Internal(format!("serialize job ledger: {e}")))?;
        self.atomic_write(&path, &bytes).await
    }

    async fn load_ws_index(&self, workspace_id: &str) -> Result<WorkspaceCheckpointIndex> {
        let path = self.ws_index_path(workspace_id)?;
        match tokio::fs::read(&path).await {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes).unwrap_or_default()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Ok(WorkspaceCheckpointIndex::default())
            }
            Err(e) => Err(Error::Internal(format!("read checkpoint index: {e}"))),
        }
    }

    async fn save_ws_index(
        &self,
        workspace_id: &str,
        idx: &WorkspaceCheckpointIndex,
    ) -> Result<()> {
        let path = self.ws_index_path(workspace_id)?;
        let bytes = serde_json::to_vec_pretty(idx)
            .map_err(|e| Error::Internal(format!("serialize checkpoint index: {e}")))?;
        self.atomic_write(&path, &bytes).await
    }

    /// Persist a completed stage's verified bytes and update both the job ledger
    /// and the workspace-wide lookup index.
    #[allow(clippy::too_many_arguments)]
    pub async fn record_stage_checkpoint(
        &self,
        ledger: &mut JobCheckpointLedger,
        stage: &str,
        input_hash: String,
        output_format: &str,
        output_bytes: &[u8],
        artifact_id: Option<Id>,
        version_id: Option<Id>,
        provider_job_id: Option<String>,
        manifest: Option<Value>,
    ) -> Result<StageCheckpoint> {
        let (output_sha256, cache_file) = self.store_blob(output_bytes, output_format).await?;
        let cp = StageCheckpoint {
            stage: stage.to_string(),
            input_hash: input_hash.clone(),
            output_sha256,
            output_bytes_len: output_bytes.len() as u64,
            output_format: output_format.to_string(),
            artifact_id,
            version_id,
            cache_file: Some(cache_file),
            provider_job_id: provider_job_id.clone(),
            manifest,
            verified_at: Utc::now(),
        };
        if let Some(pjid) = &provider_job_id {
            ledger.provider_job_id = Some(pjid.clone());
        }
        ledger.stages.insert(stage.to_string(), cp.clone());
        ledger.updated_at = Utc::now();
        self.save_job_ledger(ledger).await?;

        let mut idx = self.load_ws_index(&ledger.workspace_id).await?;
        idx.by_stage_input
            .insert(format!("{stage}:{input_hash}"), cp.clone());
        if let Some(pjid) = &provider_job_id {
            idx.by_provider_job.insert(pjid.clone(), cp.clone());
        }
        self.save_ws_index(&ledger.workspace_id, &idx).await?;

        Ok(cp)
    }

    /// Find a verified checkpoint matching `(stage, input_hash)` (checking the
    /// current/prior job ledger first, then the workspace index) and verify its
    /// bytes on disk. Returns `(checkpoint, verified_bytes)` on hit.
    pub async fn find_verified_stage(
        &self,
        workspace_id: &str,
        ledger: Option<&JobCheckpointLedger>,
        stage: &str,
        input_hash: &str,
    ) -> Option<(StageCheckpoint, Vec<u8>)> {
        if let Some(l) = ledger {
            if let Some(cp) = l.stages.get(stage) {
                if cp.input_hash == input_hash {
                    if let Some(bytes) = self.load_verified_blob(cp).await {
                        return Some((cp.clone(), bytes));
                    }
                }
            }
        }
        let idx = self.load_ws_index(workspace_id).await.ok()?;
        let key = format!("{stage}:{input_hash}");
        let cp = idx.by_stage_input.get(&key)?;
        let bytes = self.load_verified_blob(cp).await?;
        Some((cp.clone(), bytes))
    }

    /// Look up a verified checkpoint by reconciled remote `provider_job_id`.
    pub async fn find_by_provider_job_id(
        &self,
        workspace_id: &str,
        provider_job_id: &str,
    ) -> Option<(StageCheckpoint, Vec<u8>)> {
        let idx = self.load_ws_index(workspace_id).await.ok()?;
        let cp = idx.by_provider_job.get(provider_job_id)?;
        let bytes = self.load_verified_blob(cp).await?;
        Some((cp.clone(), bytes))
    }

    /// Evaluate a multi-stage pipeline against persisted checkpoints, verifying
    /// integrity and cascading invalidation whenever an input changes or a
    /// checkpoint fails verification.
    pub async fn plan_resume(
        &self,
        workspace_id: &str,
        ledger: Option<&JobCheckpointLedger>,
        stage_inputs: &[(String, String)],
    ) -> ResumePlan {
        let mut decisions = Vec::with_capacity(stage_inputs.len());
        let mut reused_stages = Vec::new();
        let mut rerun_stages = Vec::new();
        let mut upstream_invalidated = false;

        for (stage, input_hash) in stage_inputs {
            if upstream_invalidated {
                rerun_stages.push(stage.clone());
                decisions.push(StageResumeDecision::Run {
                    stage: stage.clone(),
                    reason: "upstream_invalidated".into(),
                });
                continue;
            }
            if let Some((cp, _bytes)) = self
                .find_verified_stage(workspace_id, ledger, stage, input_hash)
                .await
            {
                reused_stages.push(stage.clone());
                decisions.push(StageResumeDecision::ReuseVerified {
                    stage: stage.clone(),
                    checkpoint: Box::new(cp),
                });
            } else {
                let reason = match ledger.and_then(|l| l.stages.get(stage)) {
                    Some(prev) if prev.input_hash != *input_hash => "input_changed",
                    Some(_) => "checksum_mismatch",
                    None => "missing_checkpoint",
                };
                upstream_invalidated = true;
                rerun_stages.push(stage.clone());
                decisions.push(StageResumeDecision::Run {
                    stage: stage.clone(),
                    reason: reason.into(),
                });
            }
        }

        ResumePlan {
            decisions,
            reused_stages,
            rerun_stages,
        }
    }

    // -----------------------------------------------------------------------
    // TTS stage checkpoints
    // -----------------------------------------------------------------------

    async fn load_tts_index(&self, workspace_id: &str) -> Result<WorkspaceTtsIndex> {
        let path = self.ws_tts_index_path(workspace_id)?;
        match tokio::fs::read(&path).await {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes).unwrap_or_default()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(WorkspaceTtsIndex::default()),
            Err(e) => Err(Error::Internal(format!("read tts checkpoint index: {e}"))),
        }
    }

    async fn save_tts_index(&self, workspace_id: &str, idx: &WorkspaceTtsIndex) -> Result<()> {
        let path = self.ws_tts_index_path(workspace_id)?;
        let bytes = serde_json::to_vec_pretty(idx)
            .map_err(|e| Error::Internal(format!("serialize tts checkpoint index: {e}")))?;
        self.atomic_write(&path, &bytes).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn record_tts_checkpoint(
        &self,
        workspace_id: &str,
        input_hash: String,
        format: &str,
        mime: &str,
        audio_bytes: &[u8],
        duration_ms: Option<i64>,
        visemes: Option<TtsVisemeTimeline>,
        provider_job_id: Option<String>,
    ) -> Result<TtsStageCheckpoint> {
        let (output_sha256, cache_file) = self.store_blob(audio_bytes, format).await?;
        let cp = TtsStageCheckpoint {
            input_hash: input_hash.clone(),
            output_sha256,
            output_bytes_len: audio_bytes.len() as u64,
            format: format.to_string(),
            mime: mime.to_string(),
            duration_ms,
            visemes,
            provider_job_id,
            cache_file,
            verified_at: Utc::now(),
        };
        let mut idx = self.load_tts_index(workspace_id).await?;
        idx.by_input_hash.insert(input_hash, cp.clone());
        self.save_tts_index(workspace_id, &idx).await?;
        Ok(cp)
    }

    pub async fn find_verified_tts(
        &self,
        workspace_id: &str,
        input_hash: &str,
    ) -> Option<(TtsStageCheckpoint, Vec<u8>)> {
        let idx = self.load_tts_index(workspace_id).await.ok()?;
        let cp = idx.by_input_hash.get(input_hash)?;
        if safe_segment(&cp.cache_file, "cache_file").is_err() {
            return None;
        }
        let bytes = tokio::fs::read(self.blobs_dir().join(&cp.cache_file))
            .await
            .ok()?;
        if bytes.len() as u64 != cp.output_bytes_len || sha256_hex(&bytes) != cp.output_sha256 {
            return None;
        }
        Some((cp.clone(), bytes))
    }
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_stage_hash_is_order_independent_and_sensitive_to_changes() {
        let p1 = json!({ "b": 2, "a": { "y": true, "x": 1 } });
        let p2 = json!({ "a": { "x": 1, "y": true }, "b": 2 });
        let h1 = compute_3d_stage_input_hash(&StageHashInput {
            stage: "generate",
            provider_id: "otto-forge",
            prompt: Some("Knight"),
            image_sha256: None,
            source_mesh_sha256: None,
            output_format: "glb",
            preset: Some("low_poly_prop"),
            poly_budget: Some(5000),
            seed: Some(42),
            params: &p1,
        });
        let h2 = compute_3d_stage_input_hash(&StageHashInput {
            stage: "generate",
            provider_id: "otto-forge",
            prompt: Some("Knight"),
            image_sha256: None,
            source_mesh_sha256: None,
            output_format: "glb",
            preset: Some("low_poly_prop"),
            poly_budget: Some(5000),
            seed: Some(42),
            params: &p2,
        });
        assert_eq!(h1, h2);

        let h3 = compute_3d_stage_input_hash(&StageHashInput {
            stage: "generate",
            provider_id: "otto-forge",
            prompt: Some("Knight"),
            image_sha256: None,
            source_mesh_sha256: None,
            output_format: "glb",
            preset: Some("low_poly_prop"),
            poly_budget: Some(8000), // changed poly budget
            seed: Some(42),
            params: &p1,
        });
        assert_ne!(h1, h3);
    }

    #[tokio::test]
    async fn checkpoint_store_reuses_valid_stages_and_invalidates_only_changed_downstream() {
        let dir = tempfile::tempdir().unwrap();
        let store = CheckpointStore::new(dir.path());
        let mut ledger =
            JobCheckpointLedger::new("job-1".into(), "ws-1".into(), "otto-forge".into());

        let gen_hash = compute_3d_stage_input_hash(&StageHashInput {
            stage: "generate",
            provider_id: "otto-forge",
            prompt: Some("Stone tower"),
            image_sha256: None,
            source_mesh_sha256: None,
            output_format: "glb",
            preset: None,
            poly_budget: Some(10_000),
            seed: Some(7),
            params: &json!({}),
        });
        let gen_bytes = b"glTF-gen-bytes".to_vec();
        let cp_gen = store
            .record_stage_checkpoint(
                &mut ledger,
                "generate",
                gen_hash.clone(),
                "glb",
                &gen_bytes,
                Some("art-1".into()),
                Some("ver-1".into()),
                Some("remote-provider-job-99".into()),
                Some(json!({ "provider_job_id": "remote-provider-job-99" })),
            )
            .await
            .unwrap();

        let gr_hash_v1 = compute_3d_stage_input_hash(&StageHashInput {
            stage: "gameready",
            provider_id: "otto-forge",
            prompt: None,
            image_sha256: None,
            source_mesh_sha256: Some(&cp_gen.output_sha256),
            output_format: "glb",
            preset: None,
            poly_budget: Some(5_000),
            seed: Some(7),
            params: &json!({}),
        });
        let gr_bytes = b"glTF-gameready-bytes".to_vec();
        let cp_gr = store
            .record_stage_checkpoint(
                &mut ledger,
                "gameready",
                gr_hash_v1.clone(),
                "glb",
                &gr_bytes,
                Some("art-1".into()),
                Some("ver-2".into()),
                None,
                None,
            )
            .await
            .unwrap();

        let rig_hash = compute_3d_stage_input_hash(&StageHashInput {
            stage: "rig",
            provider_id: "otto-forge",
            prompt: None,
            image_sha256: None,
            source_mesh_sha256: Some(&cp_gr.output_sha256),
            output_format: "glb",
            preset: None,
            poly_budget: Some(5_000),
            seed: Some(7),
            params: &json!({}),
        });

        // 1. Resume with unchanged generate & gameready, missing rig -> reuses first two, runs only rig.
        let plan = store
            .plan_resume(
                "ws-1",
                Some(&ledger),
                &[
                    ("generate".into(), gen_hash.clone()),
                    ("gameready".into(), gr_hash_v1.clone()),
                    ("rig".into(), rig_hash.clone()),
                ],
            )
            .await;
        assert_eq!(plan.reused_stages, vec!["generate", "gameready"]);
        assert_eq!(plan.rerun_stages, vec!["rig"]);

        // 2. Change gameready poly_budget -> generate is STILL reused, gameready & downstream rig rerun.
        let gr_hash_v2 = compute_3d_stage_input_hash(&StageHashInput {
            stage: "gameready",
            provider_id: "otto-forge",
            prompt: None,
            image_sha256: None,
            source_mesh_sha256: Some(&cp_gen.output_sha256),
            output_format: "glb",
            preset: None,
            poly_budget: Some(3_000),
            seed: Some(7),
            params: &json!({}),
        });
        let plan_changed = store
            .plan_resume(
                "ws-1",
                Some(&ledger),
                &[
                    ("generate".into(), gen_hash.clone()),
                    ("gameready".into(), gr_hash_v2),
                    ("rig".into(), rig_hash.clone()),
                ],
            )
            .await;
        assert_eq!(plan_changed.reused_stages, vec!["generate"]);
        assert_eq!(plan_changed.rerun_stages, vec!["gameready", "rig"]);

        // 3. Reconciled provider job ID lookup returns verified bytes.
        let (found_cp, found_bytes) = store
            .find_by_provider_job_id("ws-1", "remote-provider-job-99")
            .await
            .unwrap();
        assert_eq!(found_cp.output_sha256, cp_gen.output_sha256);
        assert_eq!(found_bytes, gen_bytes);

        // 4. Corrupted blob fails verification and triggers rerun instead of trusting bad bytes.
        let blob_path = store.blobs_dir().join(cp_gr.cache_file.as_deref().unwrap());
        tokio::fs::write(&blob_path, b"corrupted").await.unwrap();
        let plan_corrupt = store
            .plan_resume(
                "ws-1",
                Some(&ledger),
                &[
                    ("generate".into(), gen_hash),
                    ("gameready".into(), gr_hash_v1),
                    ("rig".into(), rig_hash),
                ],
            )
            .await;
        assert_eq!(plan_corrupt.reused_stages, vec!["generate"]);
        assert_eq!(plan_corrupt.rerun_stages, vec!["gameready", "rig"]);
        assert!(matches!(
            &plan_corrupt.decisions[1],
            StageResumeDecision::Run { reason, .. } if reason == "checksum_mismatch"
        ));
    }

    #[tokio::test]
    async fn tts_checkpoint_reuses_verified_audio_for_identical_inputs() {
        let dir = tempfile::tempdir().unwrap();
        let store = CheckpointStore::new(dir.path());
        let h = compute_tts_stage_input_hash(&TtsStageHashInput {
            provider_id: "openai-tts",
            voice_id: "alloy",
            text: "Hold the gate!",
            speed: 1.0,
            format: "wav",
            model: Some("tts-1"),
            voice_settings: None,
        });
        let wav = b"RIFF....WAVEfmt ".to_vec();
        let cp = store
            .record_tts_checkpoint(
                "ws-1",
                h.clone(),
                "wav",
                "audio/wav",
                &wav,
                Some(850),
                None,
                Some("tts-remote-77".into()),
            )
            .await
            .unwrap();
        let (hit, bytes) = store.find_verified_tts("ws-1", &h).await.unwrap();
        assert_eq!(hit.output_sha256, cp.output_sha256);
        assert_eq!(hit.provider_job_id.as_deref(), Some("tts-remote-77"));
        assert_eq!(bytes, wav);
    }
}
