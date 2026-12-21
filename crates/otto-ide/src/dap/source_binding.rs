//! Bind debugger source locations to the code actually running (OT-17.02).
//!
//! Compares workspace source files (SHA-256 content digests, modification times,
//! and git revisions) against the launched or attached build artifact / source map
//! fingerprint. Flags stale breakpoints and stack frames with an explicit rebuild
//! or matching-revision inspection prompt instead of silently stepping on shifted lines.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use otto_core::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::types::{IdeBreakpoint, IdeStackFrame, IdeTargetKind, IdeTargetSpec};

/// Maximum file size hashed in-process for build artifacts (64 MiB).
const MAX_ARTIFACT_HASH_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum source file size hashed for binding verification (16 MiB).
const MAX_SOURCE_HASH_BYTES: u64 = 16 * 1024 * 1024;
/// Maximum git commits scanned per file when locating a matching historical revision.
const MAX_GIT_HISTORY_SCAN: usize = 32;

// ---------------------------------------------------------------------------
// Fingerprint & Verification Types
// ---------------------------------------------------------------------------

/// Fingerprint of the running binary, bundle, or attached debug target.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildArtifactFingerprint {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_path: Option<String>,
    /// Build artifact last-modified timestamp in milliseconds since Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_mtime_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_sha256: Option<String>,
    /// Git commit SHA embedded in or recorded for the running artifact, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub built_revision: Option<String>,
    /// Expected SHA-256 hex digest per normalized source path (e.g. from a source map
    /// `sourcesContent` or build-time manifest).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub source_digests: BTreeMap<String, String>,
    /// Timestamp when this fingerprint was recorded.
    #[serde(default)]
    pub recorded_at_ms: u64,
    /// `true` when attached to an already-running process / older binary.
    #[serde(default)]
    pub is_attach: bool,
}

impl BuildArtifactFingerprint {
    /// Capture a lightweight fingerprint for a local artifact path (file mtime +
    /// optional companion `.map` source-map digests + optional sidecar
    /// `.otto-build-fingerprint.json`).
    pub fn from_local_artifact(
        artifact_path: &Path,
        workspace_root: Option<&Path>,
        is_attach: bool,
    ) -> Option<Self> {
        let meta = std::fs::metadata(artifact_path).ok()?;
        if !meta.is_file() {
            return None;
        }
        let artifact_mtime_ms = meta.modified().ok().and_then(system_time_to_ms);
        let artifact_sha256 = if meta.len() <= MAX_ARTIFACT_HASH_BYTES {
            sha256_file(artifact_path).ok()
        } else {
            None
        };

        let mut source_digests = BTreeMap::new();
        let mut built_revision = None;

        // If a companion Source Map v3 (`<artifact>.map`) exists next to the artifact,
        // extract exact SHA-256 digests from its `sourcesContent`.
        let mut map_os = artifact_path.as_os_str().to_os_string();
        map_os.push(".map");
        let map_path = PathBuf::from(map_os);
        if map_path.is_file() {
            if let Ok(digests) = extract_source_map_digests(&map_path, workspace_root) {
                source_digests.extend(digests);
            }
        }

        // If a sidecar `<artifact>.otto-fingerprint.json` exists, absorb its revision & digests.
        let mut sidecar_os = artifact_path.as_os_str().to_os_string();
        sidecar_os.push(".otto-fingerprint.json");
        let sidecar_path = PathBuf::from(sidecar_os);
        if sidecar_path.is_file() {
            if let Ok(raw) = std::fs::read_to_string(&sidecar_path) {
                if let Ok(sidecar) = serde_json::from_str::<SidecarBuildFingerprint>(&raw) {
                    if sidecar.built_revision.is_some() {
                        built_revision = sidecar.built_revision;
                    }
                    for (k, v) in sidecar.source_digests {
                        let norm = normalize_key_path(&k, workspace_root);
                        source_digests.insert(norm, v.to_ascii_lowercase());
                    }
                }
            }
        }

        // If the artifact itself is an interpreted source file (no companion map),
        // also record its own digest at session start so edits while paused are caught.
        if source_digests.is_empty() && is_interpreted_source_file(artifact_path) {
            if let Some(digest) = artifact_sha256.clone() {
                let norm = normalize_key_path(&artifact_path.to_string_lossy(), workspace_root);
                source_digests.insert(norm, digest);
            }
        }

        Some(Self {
            artifact_path: Some(artifact_path.to_string_lossy().into_owned()),
            artifact_mtime_ms,
            artifact_sha256,
            built_revision,
            source_digests,
            recorded_at_ms: now_ms(),
            is_attach,
        })
    }

    /// Construct a fingerprint directly from a Source Map v3 `.map` file.
    pub fn from_source_map(
        map_path: &Path,
        workspace_root: Option<&Path>,
        is_attach: bool,
    ) -> Result<Self> {
        let meta = std::fs::metadata(map_path).map_err(|e| {
            Error::Invalid(format!(
                "cannot read source map '{}': {e}",
                map_path.display()
            ))
        })?;
        let artifact_mtime_ms = meta.modified().ok().and_then(system_time_to_ms);
        let artifact_sha256 = sha256_file(map_path).ok();
        let source_digests = extract_source_map_digests(map_path, workspace_root)?;
        Ok(Self {
            artifact_path: Some(map_path.to_string_lossy().into_owned()),
            artifact_mtime_ms,
            artifact_sha256,
            built_revision: None,
            source_digests,
            recorded_at_ms: now_ms(),
            is_attach,
        })
    }

    /// Returns `true` when this fingerprint holds enough information (mtime, revision,
    /// or source digests) to verify source files against the running code.
    pub fn has_verifiable_signal(&self) -> bool {
        self.artifact_mtime_ms.is_some()
            || self.built_revision.is_some()
            || !self.source_digests.is_empty()
    }
}

#[derive(Debug, Clone, Deserialize)]
struct SidecarBuildFingerprint {
    #[serde(default)]
    built_revision: Option<String>,
    #[serde(default)]
    source_digests: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceBindingStatus {
    /// Workspace source matches the running artifact / revision.
    Verified,
    /// Workspace source diverged from the running artifact; breakpoints & lines may be shifted.
    Stale,
    /// Not enough local artifact metadata to verify.
    Unverifiable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SourceMismatchReason {
    ModifiedAfterBuild {
        source_mtime_ms: u64,
        artifact_mtime_ms: u64,
        delta_ms: u64,
    },
    DigestMismatch {
        expected_sha256: String,
        actual_sha256: String,
    },
    RevisionMismatch {
        running_revision: String,
        workspace_revision: String,
    },
    SourceFileMissing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum SourceBindingAction {
    RebuildAndRestart {
        reason: String,
    },
    InspectMatchingRevision {
        revision: String,
        file_path: String,
        git_show_spec: String,
    },
    ProceedAnyway {
        warning: String,
    },
}

/// Verification result for one source file referenced by stack frames or breakpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileBindingCheck {
    pub path: String,
    pub status: SourceBindingStatus,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<SourceMismatchReason>,
    /// Git revision whose blob matches the running binary / source map, if located.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matching_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub affected_breakpoint_lines: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub affected_frame_lines: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recommended_actions: Vec<SourceBindingAction>,
}

/// Explicit rebuild / matching-revision prompt surfaced before stepping on shifted lines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RebuildPrompt {
    pub title: String,
    pub message: String,
    pub stale_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matching_revision: Option<String>,
    pub can_step_safely: bool,
    pub suggested_actions: Vec<SourceBindingAction>,
}

/// Full source-to-running-code verification report for a debug session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceBindingReport {
    pub session_id: String,
    pub fingerprint: BuildArtifactFingerprint,
    pub overall_status: SourceBindingStatus,
    pub files: Vec<FileBindingCheck>,
    pub stale_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rebuild_prompt: Option<RebuildPrompt>,
    pub checked_at_ms: u64,
}

/// Decision returned before stepping when source files may not match the running binary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum StepPreflightVerdict {
    Allow,
    PromptBeforeStepping { prompt: RebuildPrompt },
}

/// Per-session state held inside [`super::session_entry::SessionEntry`].
#[derive(Debug, Clone, Default)]
pub(super) struct SessionSourceBindingState {
    pub(super) fingerprint: Option<BuildArtifactFingerprint>,
    pub(super) latest_report: Option<SourceBindingReport>,
    /// `stop_seq` for which `latest_report` was computed so stepping cannot race pending verification.
    pub(super) verified_at_stop_seq: Option<u32>,
    /// `state_version` / `stop_seq` at which the user explicitly acknowledged stale sources.
    pub(super) acknowledged_at_stop_seq: Option<u32>,
    /// Avoid spamming identical console warnings on repeated stops for the same stale set.
    pub(super) last_warned_files: Vec<String>,
}

// ---------------------------------------------------------------------------
// Core Verification Engine
// ---------------------------------------------------------------------------

/// Verify source files referenced by `frames` and `breakpoints` against `fingerprint`.
///
/// Designed to run synchronously inside `tokio::task::spawn_blocking` or unit tests.
pub fn verify_source_bindings(
    session_id: &str,
    workspace_root: Option<&Path>,
    fingerprint: &BuildArtifactFingerprint,
    frames: &[IdeStackFrame],
    breakpoints: &[IdeBreakpoint],
) -> SourceBindingReport {
    let checked_at_ms = now_ms();
    if !fingerprint.has_verifiable_signal() {
        return SourceBindingReport {
            session_id: session_id.to_string(),
            fingerprint: fingerprint.clone(),
            overall_status: SourceBindingStatus::Unverifiable,
            files: Vec::new(),
            stale_files: Vec::new(),
            rebuild_prompt: None,
            checked_at_ms,
        };
    }

    // Collect every unique file referenced by active stack frames or enabled breakpoints.
    let mut frame_lines_by_file: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    for frame in frames {
        if let Some(path) = frame
            .path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let norm = normalize_key_path(path, workspace_root);
            let lines = frame_lines_by_file.entry(norm).or_default();
            if !lines.contains(&frame.line) {
                lines.push(frame.line);
            }
        }
    }

    let mut bp_lines_by_file: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    for bp in breakpoints {
        if !bp.enabled || bp.path.trim().is_empty() {
            continue;
        }
        let norm = normalize_key_path(&bp.path, workspace_root);
        let lines = bp_lines_by_file.entry(norm).or_default();
        if !lines.contains(&bp.line) {
            lines.push(bp.line);
        }
    }

    let mut candidate_files: BTreeSet<String> = BTreeSet::new();
    candidate_files.extend(frame_lines_by_file.keys().cloned());
    candidate_files.extend(bp_lines_by_file.keys().cloned());

    // If neither frames nor breakpoints were supplied yet (e.g. immediately on attach),
    // verify any files listed in `fingerprint.source_digests`.
    if candidate_files.is_empty() {
        for key in fingerprint.source_digests.keys() {
            candidate_files.insert(normalize_key_path(key, workspace_root));
        }
    }

    let workspace_head = workspace_root.and_then(git_head_revision_sync);
    let mut file_checks = Vec::with_capacity(candidate_files.len());
    let mut stale_files = Vec::new();
    let mut any_verified = false;
    let mut first_matching_rev: Option<String> = None;

    for rel_or_abs in candidate_files {
        let abs_path = resolve_source_path(&rel_or_abs, workspace_root);
        let affected_frame_lines = frame_lines_by_file
            .get(&rel_or_abs)
            .cloned()
            .unwrap_or_default();
        let affected_breakpoint_lines = bp_lines_by_file
            .get(&rel_or_abs)
            .cloned()
            .unwrap_or_default();

        let check = verify_single_file(
            &rel_or_abs,
            &abs_path,
            workspace_root,
            workspace_head.as_deref(),
            fingerprint,
            affected_frame_lines,
            affected_breakpoint_lines,
        );
        match check.status {
            SourceBindingStatus::Stale => {
                stale_files.push(check.path.clone());
                if first_matching_rev.is_none() {
                    first_matching_rev = check.matching_revision.clone();
                }
            }
            SourceBindingStatus::Verified => {
                any_verified = true;
            }
            SourceBindingStatus::Unverifiable => {}
        }
        file_checks.push(check);
    }

    let overall_status = if !stale_files.is_empty() {
        SourceBindingStatus::Stale
    } else if any_verified {
        SourceBindingStatus::Verified
    } else {
        SourceBindingStatus::Unverifiable
    };

    let rebuild_prompt = if !stale_files.is_empty() {
        let mut suggested_actions = Vec::new();
        for check in &file_checks {
            if check.status == SourceBindingStatus::Stale {
                for action in &check.recommended_actions {
                    if !suggested_actions.contains(action) {
                        suggested_actions.push(action.clone());
                    }
                }
            }
        }
        let title = if fingerprint.is_attach {
            "Attached binary does not match workspace source".to_string()
        } else {
            "Source files changed after build — rebuild before stepping".to_string()
        };
        let rev_hint = first_matching_rev
            .as_deref()
            .map(|r| format!(" Matching git revision: {}.", &r[..r.len().min(12)]))
            .unwrap_or_default();
        let message = format!(
            "{} source file(s) ({}) differ from the code currently running; breakpoints and stepped lines may be shifted.{} Rebuild or open the matching revision before stepping.",
            stale_files.len(),
            stale_files.join(", "),
            rev_hint
        );
        Some(RebuildPrompt {
            title,
            message,
            stale_files: stale_files.clone(),
            matching_revision: first_matching_rev,
            can_step_safely: false,
            suggested_actions,
        })
    } else {
        None
    };

    SourceBindingReport {
        session_id: session_id.to_string(),
        fingerprint: fingerprint.clone(),
        overall_status,
        files: file_checks,
        stale_files,
        rebuild_prompt,
        checked_at_ms,
    }
}

/// Evaluate whether stepping should proceed or prompt the developer first.
pub fn check_before_step(
    report: Option<&SourceBindingReport>,
    acknowledged_at_stop_seq: Option<u32>,
    current_stop_seq: u32,
) -> StepPreflightVerdict {
    let Some(report) = report else {
        return StepPreflightVerdict::Allow;
    };
    if report.overall_status != SourceBindingStatus::Stale {
        return StepPreflightVerdict::Allow;
    }
    if acknowledged_at_stop_seq == Some(current_stop_seq) {
        return StepPreflightVerdict::Allow;
    }
    match &report.rebuild_prompt {
        Some(prompt) => StepPreflightVerdict::PromptBeforeStepping {
            prompt: prompt.clone(),
        },
        None => StepPreflightVerdict::Allow,
    }
}

/// Load a source file's exact contents from git at `revision` so the debugger can
/// display the matching revision before stepping.
#[allow(clippy::disallowed_methods)] // sync helper called inside spawn_blocking or unit tests
pub fn load_source_at_revision(
    workspace_root: &Path,
    revision: &str,
    rel_or_abs_path: &str,
) -> Result<String> {
    let rev = revision.trim();
    if rev.is_empty()
        || rev.starts_with('-')
        || !rev
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/' | '~' | '^'))
    {
        return Err(Error::Invalid(format!("invalid git revision '{revision}'")));
    }
    let rel = to_workspace_rel_path(rel_or_abs_path, workspace_root)
        .ok_or_else(|| Error::Invalid(format!("path '{rel_or_abs_path}' is outside workspace")))?;
    let spec = format!("{rev}:{rel}");
    let out = otto_git_cmd::hardened_std_command()
        .args(["show", &spec])
        .current_dir(workspace_root)
        .output()
        .map_err(|e| Error::Upstream(format!("git show {spec}: {e}")))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(Error::NotFound(format!(
            "revision '{rev}' does not contain '{rel}': {stderr}"
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Build an initial fingerprint from a debug start request when the target is local.
pub(super) fn initial_fingerprint_for_target(
    target: &IdeTargetSpec,
    program: &str,
    is_attach: bool,
) -> Option<BuildArtifactFingerprint> {
    if target.kind != IdeTargetKind::Local {
        return None;
    }
    let trimmed = program.trim();
    if trimmed.is_empty() {
        return None;
    }
    let workspace_root = Path::new(&target.root);
    let candidate = {
        let p = Path::new(trimmed);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            workspace_root.join(p)
        }
    };
    BuildArtifactFingerprint::from_local_artifact(&candidate, Some(workspace_root), is_attach)
}

// ---------------------------------------------------------------------------
// Internal Verification Helpers
// ---------------------------------------------------------------------------

fn verify_single_file(
    display_path: &str,
    abs_path: &Path,
    workspace_root: Option<&Path>,
    workspace_head: Option<&str>,
    fingerprint: &BuildArtifactFingerprint,
    affected_frame_lines: Vec<u32>,
    affected_breakpoint_lines: Vec<u32>,
) -> FileBindingCheck {
    let mut reasons = Vec::new();
    let expected_digest =
        lookup_expected_digest(fingerprint, display_path, abs_path, workspace_root);
    let mut checked_any = false;
    let mut actual_digest: Option<String> = None;

    let meta = match std::fs::metadata(abs_path) {
        Ok(m) if m.is_file() => Some(m),
        _ => None,
    };

    if meta.is_none() {
        // Only mark missing if we actually expected this file from a digest or revision.
        if expected_digest.is_some() || fingerprint.built_revision.is_some() {
            reasons.push(SourceMismatchReason::SourceFileMissing);
            checked_any = true;
        }
    }

    if let Some(meta) = meta {
        // 1. Source-map / manifest digest verification (exact content equality).
        if let Some(exp) = expected_digest.as_deref() {
            checked_any = true;
            if meta.len() <= MAX_SOURCE_HASH_BYTES {
                if let Ok(actual) = sha256_file(abs_path) {
                    actual_digest = Some(actual.clone());
                    if !actual.eq_ignore_ascii_case(exp) {
                        reasons.push(SourceMismatchReason::DigestMismatch {
                            expected_sha256: exp.to_ascii_lowercase(),
                            actual_sha256: actual,
                        });
                    }
                }
            }
        }

        // 2. Build revision check (when binary carries or was recorded with a git SHA).
        if let Some(running_rev) = fingerprint.built_revision.as_deref() {
            if let Some((root, rel)) = workspace_root
                .and_then(|r| to_workspace_rel_path(display_path, r).map(|rel| (r, rel)))
            {
                if let Ok(rev_bytes) = git_show_bytes_sync(root, running_rev, &rel) {
                    checked_any = true;
                    let rev_sha = sha256_bytes(&rev_bytes);
                    let disk_sha = actual_digest
                        .clone()
                        .or_else(|| sha256_file(abs_path).ok())
                        .unwrap_or_default();
                    let _ = &actual_digest;
                    if !disk_sha.is_empty() && disk_sha != rev_sha {
                        reasons.push(SourceMismatchReason::DigestMismatch {
                            expected_sha256: rev_sha,
                            actual_sha256: disk_sha,
                        });
                        if let Some(head) = workspace_head {
                            if !revisions_match(running_rev, head) {
                                reasons.push(SourceMismatchReason::RevisionMismatch {
                                    running_revision: running_rev.to_string(),
                                    workspace_revision: head.to_string(),
                                });
                            }
                        }
                    }
                }
            }
        }

        // 3. Mtime check against the compiled binary / artifact timestamp.
        // Only applied if we did not already prove exact digest equality above.
        let digest_proven_equal = checked_any && reasons.is_empty() && expected_digest.is_some();
        if !digest_proven_equal {
            if let (Some(art_ms), Some(src_ms)) = (
                fingerprint.artifact_mtime_ms,
                meta.modified().ok().and_then(system_time_to_ms),
            ) {
                checked_any = true;
                if src_ms > art_ms {
                    reasons.push(SourceMismatchReason::ModifiedAfterBuild {
                        source_mtime_ms: src_ms,
                        artifact_mtime_ms: art_ms,
                        delta_ms: src_ms.saturating_sub(art_ms),
                    });
                }
            }
        }
    }

    if reasons.is_empty() {
        return FileBindingCheck {
            path: display_path.to_string(),
            status: if checked_any {
                SourceBindingStatus::Verified
            } else {
                SourceBindingStatus::Unverifiable
            },
            reasons,
            matching_revision: fingerprint.built_revision.clone(),
            affected_breakpoint_lines,
            affected_frame_lines,
            recommended_actions: Vec::new(),
        };
    }

    // Identify the git revision that matches the running code so we can offer it
    // before the developer steps on shifted lines.
    let matching_revision = workspace_root.and_then(|root| {
        find_matching_git_revision(
            root,
            display_path,
            fingerprint.built_revision.as_deref(),
            expected_digest.as_deref(),
            fingerprint.artifact_mtime_ms,
        )
    });

    let mut recommended_actions = Vec::new();
    if let Some(rev) = matching_revision.as_deref() {
        let rel = workspace_root
            .and_then(|r| to_workspace_rel_path(display_path, r))
            .unwrap_or_else(|| display_path.to_string());
        let short = &rev[..rev.len().min(12)];
        recommended_actions.push(SourceBindingAction::InspectMatchingRevision {
            revision: rev.to_string(),
            file_path: display_path.to_string(),
            git_show_spec: format!("{short}:{rel}"),
        });
    }
    recommended_actions.push(SourceBindingAction::RebuildAndRestart {
        reason: format!(
            "Rebuild target so the running binary matches workspace edits in '{display_path}'."
        ),
    });
    recommended_actions.push(SourceBindingAction::ProceedAnyway {
        warning: format!(
            "Stepping without rebuilding may highlight shifted lines in '{display_path}'."
        ),
    });

    FileBindingCheck {
        path: display_path.to_string(),
        status: SourceBindingStatus::Stale,
        reasons,
        matching_revision,
        affected_breakpoint_lines,
        affected_frame_lines,
        recommended_actions,
    }
}

fn find_matching_git_revision(
    workspace_root: &Path,
    display_path: &str,
    built_revision: Option<&str>,
    expected_digest: Option<&str>,
    artifact_mtime_ms: Option<u64>,
) -> Option<String> {
    let rel = to_workspace_rel_path(display_path, workspace_root)?;

    // 1. Explicit built revision recorded in fingerprint.
    if let Some(rev) = built_revision {
        if git_show_bytes_sync(workspace_root, rev, &rel).is_ok() {
            return Some(rev.to_string());
        }
    }

    // 2. Exact content digest match across recent commits touching this file.
    if let Some(exp) = expected_digest {
        for commit in git_recent_commits_for_file_sync(workspace_root, &rel, MAX_GIT_HISTORY_SCAN) {
            if let Ok(bytes) = git_show_bytes_sync(workspace_root, &commit, &rel) {
                if sha256_bytes(&bytes).eq_ignore_ascii_case(exp) {
                    return Some(commit);
                }
            }
        }
    }

    // 3. Timestamp-based match for attached older binaries: newest commit at or before binary mtime.
    if let Some(art_ms) = artifact_mtime_ms {
        let art_secs = art_ms / 1000;
        if let Some(commit) = git_commit_before_timestamp_sync(workspace_root, &rel, art_secs) {
            return Some(commit);
        }
    }

    None
}

fn lookup_expected_digest(
    fp: &BuildArtifactFingerprint,
    display_path: &str,
    abs_path: &Path,
    workspace_root: Option<&Path>,
) -> Option<String> {
    if fp.source_digests.is_empty() {
        return None;
    }
    let norm_display = normalize_key_path(display_path, workspace_root);
    if let Some(d) = fp.source_digests.get(&norm_display) {
        return Some(d.clone());
    }
    let abs_str = abs_path.to_string_lossy();
    if let Some(d) = fp.source_digests.get(abs_str.as_ref()) {
        return Some(d.clone());
    }
    if let Some(root) = workspace_root {
        if let Some(rel) = to_workspace_rel_path(display_path, root) {
            if let Some(d) = fp.source_digests.get(&rel) {
                return Some(d.clone());
            }
        }
    }
    None
}

fn extract_source_map_digests(
    map_path: &Path,
    workspace_root: Option<&Path>,
) -> Result<BTreeMap<String, String>> {
    let raw = std::fs::read_to_string(map_path)
        .map_err(|e| Error::Invalid(format!("read source map '{}': {e}", map_path.display())))?;
    let val: serde_json::Value = serde_json::from_str(&raw)
        .map_err(|e| Error::Invalid(format!("parse source map '{}': {e}", map_path.display())))?;
    let sources = val
        .get("sources")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| Error::Invalid("source map missing 'sources' array".into()))?;
    let contents = match val
        .get("sourcesContent")
        .and_then(serde_json::Value::as_array)
    {
        Some(arr) => arr,
        None => return Ok(BTreeMap::new()),
    };
    let source_root = val
        .get("sourceRoot")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let map_dir = map_path.parent().unwrap_or_else(|| Path::new("."));

    let mut digests = BTreeMap::new();
    for (idx, src_val) in sources.iter().enumerate() {
        let Some(src) = src_val.as_str() else {
            continue;
        };
        let Some(content) = contents.get(idx).and_then(serde_json::Value::as_str) else {
            continue;
        };
        let combined = if source_root.is_empty() {
            src.to_string()
        } else {
            format!(
                "{}/{}",
                source_root.trim_end_matches('/'),
                src.trim_start_matches('/')
            )
        };
        let resolved = if Path::new(&combined).is_absolute() {
            PathBuf::from(&combined)
        } else {
            clean_lexical_path(&map_dir.join(&combined))
        };
        let key = normalize_key_path(&resolved.to_string_lossy(), workspace_root);
        digests.insert(key, sha256_bytes(content.as_bytes()));
    }
    Ok(digests)
}

fn clean_lexical_path(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn normalize_key_path(raw: &str, workspace_root: Option<&Path>) -> String {
    let trimmed = raw.trim();
    if let Some(root) = workspace_root {
        if let Some(rel) = to_workspace_rel_path(trimmed, root) {
            return rel;
        }
    }
    trimmed.replace('\\', "/")
}

fn to_workspace_rel_path(raw: &str, workspace_root: &Path) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let p = Path::new(trimmed);
    if !p.is_absolute() {
        return Some(trimmed.trim_start_matches("./").replace('\\', "/"));
    }
    if let Ok(stripped) = p.strip_prefix(workspace_root) {
        return Some(stripped.to_string_lossy().replace('\\', "/"));
    }
    if let (Ok(canon_p), Ok(canon_root)) = (
        std::fs::canonicalize(p),
        std::fs::canonicalize(workspace_root),
    ) {
        if let Ok(stripped) = canon_p.strip_prefix(&canon_root) {
            return Some(stripped.to_string_lossy().replace('\\', "/"));
        }
    }
    None
}

fn resolve_source_path(rel_or_abs: &str, workspace_root: Option<&Path>) -> PathBuf {
    let p = Path::new(rel_or_abs);
    if p.is_absolute() {
        p.to_path_buf()
    } else if let Some(root) = workspace_root {
        root.join(p)
    } else {
        p.to_path_buf()
    }
}

fn is_interpreted_source_file(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "py" | "js" | "mjs" | "cjs" | "ts" | "mts" | "cts" | "sh" | "bash" | "zsh" | "rb"
    )
}

fn revisions_match(a: &str, b: &str) -> bool {
    let al = a.trim().to_ascii_lowercase();
    let bl = b.trim().to_ascii_lowercase();
    !al.is_empty() && !bl.is_empty() && (al == bl || al.starts_with(&bl) || bl.starts_with(&al))
}

fn sha256_file(path: &Path) -> Result<String> {
    let bytes = std::fs::read(path)
        .map_err(|e| Error::Upstream(format!("read '{}': {e}", path.display())))?;
    Ok(sha256_bytes(&bytes))
}

fn sha256_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn system_time_to_ms(t: SystemTime) -> Option<u64> {
    t.duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_millis() as u64)
}

fn now_ms() -> u64 {
    system_time_to_ms(SystemTime::now()).unwrap_or(0)
}

#[allow(clippy::disallowed_methods)] // sync helper called inside spawn_blocking / unit tests
fn git_head_revision_sync(workspace_root: &Path) -> Option<String> {
    otto_git_cmd::hardened_std_command()
        .args(["rev-parse", "HEAD"])
        .current_dir(workspace_root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
}

#[allow(clippy::disallowed_methods)] // sync helper called inside spawn_blocking / unit tests
fn git_show_bytes_sync(workspace_root: &Path, rev: &str, rel_path: &str) -> Result<Vec<u8>> {
    let spec = format!("{rev}:{rel_path}");
    let out = otto_git_cmd::hardened_std_command()
        .args(["show", &spec])
        .current_dir(workspace_root)
        .output()
        .map_err(|e| Error::Upstream(format!("git show {spec}: {e}")))?;
    if !out.status.success() {
        return Err(Error::NotFound(format!("git object '{spec}' not found")));
    }
    Ok(out.stdout)
}

#[allow(clippy::disallowed_methods)] // sync helper called inside spawn_blocking / unit tests
fn git_recent_commits_for_file_sync(
    workspace_root: &Path,
    rel_path: &str,
    limit: usize,
) -> Vec<String> {
    let limit_str = limit.to_string();
    otto_git_cmd::hardened_std_command()
        .args(["log", "-n", &limit_str, "--format=%H", "--", rel_path])
        .current_dir(workspace_root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

#[allow(clippy::disallowed_methods)] // sync helper called inside spawn_blocking / unit tests
fn git_commit_before_timestamp_sync(
    workspace_root: &Path,
    rel_path: &str,
    epoch_secs: u64,
) -> Option<String> {
    let before_arg = format!("--before=@{epoch_secs}");
    otto_git_cmd::hardened_std_command()
        .args(["log", "-n", "1", &before_arg, "--format=%H", "--", rel_path])
        .current_dir(workspace_root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .next()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn run_git(dir: &Path, args: &[&str]) -> String {
        let mut cmd = otto_git_cmd::hardened_std_command();
        otto_git_cmd::test_hermetic(&mut cmd);
        #[allow(clippy::disallowed_methods)]
        let out = cmd.args(args).current_dir(dir).output().unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn init_git_repo(dir: &Path) {
        run_git(dir, &["init"]);
        run_git(dir, &["config", "user.email", "dev@example.com"]);
        run_git(dir, &["config", "user.name", "Dev"]);
    }

    #[test]
    fn attach_to_older_binary_identifies_mismatched_files_and_offers_matching_revision() {
        let dir = tempfile::tempdir().unwrap();
        init_git_repo(dir.path());

        let src_dir = dir.path().join("src");
        std::fs::create_dir_all(&src_dir).unwrap();
        let main_rs = src_dir.join("main.rs");
        let v1_source = "fn main() {\n    let x = 10;\n    println!(\"{x}\");\n}\n";
        std::fs::write(&main_rs, v1_source).unwrap();
        run_git(dir.path(), &["add", "src/main.rs"]);
        run_git(dir.path(), &["commit", "-m", "v1"]);
        let rev_v1 = run_git(dir.path(), &["rev-parse", "HEAD"]);

        // Simulate an older binary built from v1 with recorded build revision & digest.
        let older_bin = dir.path().join("app-v1");
        std::fs::write(&older_bin, b"ELF-fake-binary-v1").unwrap();
        let mut fp =
            BuildArtifactFingerprint::from_local_artifact(&older_bin, Some(dir.path()), true)
                .expect("fingerprint");
        fp.built_revision = Some(rev_v1.clone());
        fp.source_digests
            .insert("src/main.rs".into(), sha256_bytes(v1_source.as_bytes()));

        // Developer modifies src/main.rs in v2 (shifting line numbers) without rebuilding.
        let v2_source = "// added header comment\n// another shifted line\nfn main() {\n    let x = 42;\n    println!(\"{x}\");\n}\n";
        std::fs::write(&main_rs, v2_source).unwrap();
        run_git(dir.path(), &["add", "src/main.rs"]);
        run_git(dir.path(), &["commit", "-m", "v2 shifted lines"]);

        let frames = vec![IdeStackFrame {
            id: 1,
            name: "main".into(),
            path: Some(main_rs.to_string_lossy().into_owned()),
            line: 3,
            column: 1,
            instruction_pointer_reference: None,
        }];
        let breakpoints = vec![IdeBreakpoint {
            path: main_rs.to_string_lossy().into_owned(),
            line: 5,
            enabled: true,
            ..IdeBreakpoint::default()
        }];

        let report = verify_source_bindings("dbg_1", Some(dir.path()), &fp, &frames, &breakpoints);
        assert_eq!(report.overall_status, SourceBindingStatus::Stale);
        assert_eq!(report.stale_files, vec!["src/main.rs"]);

        let check = &report.files[0];
        assert_eq!(check.status, SourceBindingStatus::Stale);
        assert_eq!(check.matching_revision.as_deref(), Some(rev_v1.as_str()));
        assert_eq!(check.affected_frame_lines, vec![3]);
        assert_eq!(check.affected_breakpoint_lines, vec![5]);
        assert!(check
            .reasons
            .iter()
            .any(|r| matches!(r, SourceMismatchReason::DigestMismatch { .. })));
        assert!(check
            .reasons
            .iter()
            .any(|r| matches!(r, SourceMismatchReason::RevisionMismatch { .. })));
        assert!(check
            .recommended_actions
            .iter()
            .any(|a| matches!(a, SourceBindingAction::InspectMatchingRevision { revision, .. } if revision == &rev_v1)));

        // Stepping must prompt before advancing on shifted lines until acknowledged.
        let preflight = check_before_step(Some(&report), None, 1);
        assert!(matches!(
            preflight,
            StepPreflightVerdict::PromptBeforeStepping { prompt } if !prompt.can_step_safely && prompt.matching_revision.as_deref() == Some(rev_v1.as_str())
        ));
        assert_eq!(
            check_before_step(Some(&report), Some(1), 1),
            StepPreflightVerdict::Allow
        );

        // Loading the offered matching revision returns the exact v1 source code.
        let loaded =
            load_source_at_revision(dir.path(), &rev_v1, "src/main.rs").expect("load v1 source");
        assert_eq!(loaded, v1_source);
    }

    #[test]
    fn source_map_v3_digest_detects_stale_and_verified_files_and_finds_git_revision() {
        let dir = tempfile::tempdir().unwrap();
        init_git_repo(dir.path());

        let src_dir = dir.path().join("src");
        let dist_dir = dir.path().join("dist");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dist_dir).unwrap();

        let original_ts = "export function add(a: number, b: number) { return a + b; }\n";
        let untouched_ts = "export const VERSION = 1;\n";
        std::fs::write(src_dir.join("math.ts"), original_ts).unwrap();
        std::fs::write(src_dir.join("version.ts"), untouched_ts).unwrap();
        run_git(dir.path(), &["add", "."]);
        run_git(dir.path(), &["commit", "-m", "initial ts"]);
        let rev1 = run_git(dir.path(), &["rev-parse", "HEAD"]);

        let map_json = serde_json::json!({
            "version": 3,
            "sources": ["../src/math.ts", "../src/version.ts"],
            "sourcesContent": [original_ts, untouched_ts],
            "mappings": ""
        });
        let map_path = dist_dir.join("bundle.js.map");
        std::fs::write(&map_path, serde_json::to_string(&map_json).unwrap()).unwrap();
        let fp = BuildArtifactFingerprint::from_source_map(&map_path, Some(dir.path()), false)
            .expect("source map fingerprint");

        // Edit math.ts locally without rebuilding bundle.js.map; leave version.ts untouched.
        std::fs::write(
            src_dir.join("math.ts"),
            "export function add(a: number, b: number) { return a + b + 1; }\n",
        )
        .unwrap();

        let bps = vec![
            IdeBreakpoint {
                path: "src/math.ts".into(),
                line: 1,
                enabled: true,
                ..IdeBreakpoint::default()
            },
            IdeBreakpoint {
                path: "src/version.ts".into(),
                line: 1,
                enabled: true,
                ..IdeBreakpoint::default()
            },
        ];

        let report = verify_source_bindings("dbg_js", Some(dir.path()), &fp, &[], &bps);
        assert_eq!(report.overall_status, SourceBindingStatus::Stale);
        assert_eq!(report.stale_files, vec!["src/math.ts"]);

        let math_check = report
            .files
            .iter()
            .find(|f| f.path == "src/math.ts")
            .unwrap();
        assert_eq!(math_check.status, SourceBindingStatus::Stale);
        assert_eq!(
            math_check.matching_revision.as_deref(),
            Some(rev1.as_str()),
            "git history digest scan must locate exact commit matching sourcesContent"
        );

        let ver_check = report
            .files
            .iter()
            .find(|f| f.path == "src/version.ts")
            .unwrap();
        assert_eq!(ver_check.status, SourceBindingStatus::Verified);
    }

    #[test]
    fn mtime_check_flags_source_edited_after_binary_timestamp() {
        let dir = tempfile::tempdir().unwrap();
        let src_path = dir.path().join("worker.go");
        std::fs::write(&src_path, "package main\nfunc main() {}\n").unwrap();

        let src_mtime_ms = std::fs::metadata(&src_path)
            .unwrap()
            .modified()
            .ok()
            .and_then(system_time_to_ms)
            .unwrap();

        // Binary was built 60 seconds earlier than the current source mtime.
        let fp = BuildArtifactFingerprint {
            artifact_path: Some(dir.path().join("worker").to_string_lossy().into_owned()),
            artifact_mtime_ms: Some(src_mtime_ms.saturating_sub(60_000)),
            artifact_sha256: None,
            built_revision: None,
            source_digests: BTreeMap::new(),
            recorded_at_ms: src_mtime_ms,
            is_attach: true,
        };

        let frames = vec![IdeStackFrame {
            id: 1,
            name: "main.main".into(),
            path: Some(src_path.to_string_lossy().into_owned()),
            line: 2,
            column: 1,
            instruction_pointer_reference: None,
        }];

        let report = verify_source_bindings("dbg_go", Some(dir.path()), &fp, &frames, &[]);
        assert_eq!(report.overall_status, SourceBindingStatus::Stale);
        assert!(report.files[0]
            .reasons
            .iter()
            .any(|r| matches!(r, SourceMismatchReason::ModifiedAfterBuild { delta_ms, .. } if *delta_ms >= 60_000)));
        assert!(report.rebuild_prompt.is_some());

        // When binary timestamp is >= source mtime, verification passes cleanly.
        let fresh_fp = BuildArtifactFingerprint {
            artifact_mtime_ms: Some(src_mtime_ms.saturating_add(1_000)),
            ..fp
        };
        let fresh_report =
            verify_source_bindings("dbg_go", Some(dir.path()), &fresh_fp, &frames, &[]);
        assert_eq!(fresh_report.overall_status, SourceBindingStatus::Verified);
        assert!(fresh_report.rebuild_prompt.is_none());
        assert_eq!(
            check_before_step(Some(&fresh_report), None, 1),
            StepPreflightVerdict::Allow
        );
    }

    #[tokio::test]
    async fn dap_manager_source_binding_lifecycle_gates_stepping_and_loads_matching_revision() {
        let dir = tempfile::tempdir().unwrap();
        init_git_repo(dir.path());

        let app_rs = dir.path().join("app.rs");
        let rev1_src = "fn run() {\n    let v = 1;\n    println!(\"{v}\");\n}\n";
        std::fs::write(&app_rs, rev1_src).unwrap();
        run_git(dir.path(), &["add", "app.rs"]);
        run_git(dir.path(), &["commit", "-m", "rev1"]);
        let rev1 = run_git(dir.path(), &["rev-parse", "HEAD"]);

        std::fs::write(
            &app_rs,
            "// shifted\nfn run() {\n    let v = 2;\n    println!(\"{v}\");\n}\n",
        )
        .unwrap();
        run_git(dir.path(), &["add", "app.rs"]);
        run_git(dir.path(), &["commit", "-m", "rev2"]);

        let mgr = crate::dap::DapManager::new(dir.path().join(".otto-dap"));
        let req = crate::types::IdeStartDebugReq {
            target: IdeTargetSpec::local(dir.path().to_string_lossy().into_owned()),
            language: "rust".into(),
            breakpoints: vec![IdeBreakpoint {
                path: app_rs.to_string_lossy().into_owned(),
                line: 3,
                enabled: true,
                ..IdeBreakpoint::default()
            }],
            ..Default::default()
        };
        let entry = crate::dap::session_entry::SessionEntry::new(
            1,
            (
                "dbg_mgr_1".into(),
                "Attach app".into(),
                "rust".into(),
                "lldb-dap".into(),
            ),
            Vec::new(),
            req,
            crate::dap::DapStartContext::default(),
        );
        entry.mutate_and_broadcast(|snap| {
            snap.state = crate::types::IdeDebugState::Paused;
            snap.stop_seq = 2;
            snap.stack_frames = vec![IdeStackFrame {
                id: 1,
                name: "run".into(),
                path: Some(app_rs.to_string_lossy().into_owned()),
                line: 2,
                column: 1,
                instruction_pointer_reference: None,
            }];
        });
        mgr.sessions.insert("dbg_mgr_1".into(), entry);

        mgr.set_session_build_fingerprint(
            "dbg_mgr_1",
            BuildArtifactFingerprint {
                artifact_path: Some(dir.path().join("app").to_string_lossy().into_owned()),
                built_revision: Some(rev1.clone()),
                is_attach: true,
                ..BuildArtifactFingerprint::default()
            },
        )
        .expect("set fingerprint");

        let report = mgr
            .verify_session_source_binding("dbg_mgr_1")
            .await
            .expect("verify binding");
        assert_eq!(report.overall_status, SourceBindingStatus::Stale);
        assert_eq!(report.stale_files, vec!["app.rs"]);

        let gate = mgr
            .check_step_source_binding("dbg_mgr_1")
            .expect("step preflight");
        assert!(matches!(
            gate,
            StepPreflightVerdict::PromptBeforeStepping { .. }
        ));

        let matching_src = mgr
            .read_matching_source_revision("dbg_mgr_1", "app.rs", &rev1)
            .await
            .expect("read matching revision");
        assert_eq!(matching_src, rev1_src);

        mgr.acknowledge_stale_source_binding("dbg_mgr_1")
            .expect("acknowledge stale");
        assert_eq!(
            mgr.check_step_source_binding("dbg_mgr_1")
                .expect("step after ack"),
            StepPreflightVerdict::Allow
        );
    }

    #[tokio::test]
    async fn step_over_blocks_while_verification_pending_and_proceeds_after_ack() {
        use std::sync::Arc;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let dir = tempfile::tempdir().expect("tempdir");
        run_git(dir.path(), &["init"]);
        let app_rs = dir.path().join("app.rs");
        let rev1_src = "fn run() {\n    let x = 1;\n    println!(\"{x}\");\n}\n";
        std::fs::write(&app_rs, rev1_src).expect("write rev1");
        run_git(dir.path(), &["add", "app.rs"]);
        run_git(dir.path(), &["commit", "-m", "v1"]);
        let rev1 = run_git(dir.path(), &["rev-parse", "HEAD"]);
        std::fs::write(
            &app_rs,
            "fn run() {\n    let x = 2;\n    let y = 3;\n    println!(\"{x} {y}\");\n}\n",
        )
        .expect("write modified");

        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let (mut sr, mut sw) = tokio::io::split(server_io);
        let next_requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let next_requests_srv = Arc::clone(&next_requests);

        let srv = tokio::spawn(async move {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            while let Ok(n) = sr.read(&mut chunk).await {
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
                while let Some(hdr_end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let hdr = String::from_utf8_lossy(&buf[..hdr_end]);
                    let len = hdr
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .and_then(|v| v.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    let total = hdr_end + 4 + len;
                    if buf.len() < total {
                        break;
                    }
                    let body: serde_json::Value =
                        serde_json::from_slice(&buf[hdr_end + 4..total]).unwrap_or_default();
                    buf.drain(..total);
                    let cmd = body.get("command").and_then(|v| v.as_str()).unwrap_or("");
                    let seq = body.get("seq").and_then(|v| v.as_i64()).unwrap_or(1);
                    if cmd == "next" {
                        next_requests_srv.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                    let resp = serde_json::json!({
                        "seq": seq + 100,
                        "type": "response",
                        "request_seq": seq,
                        "success": true,
                        "command": cmd,
                        "body": {}
                    })
                    .to_string();
                    let frame = format!("Content-Length: {}\r\n\r\n{}", resp.len(), resp);
                    let _ = sw.write_all(frame.as_bytes()).await;
                    let _ = sw.flush().await;
                }
            }
        });

        let (cr, cw) = tokio::io::split(client_io);
        let (event_tx, _event_rx) =
            tokio::sync::mpsc::unbounded_channel::<crate::dap::wire::DapEvent>();
        let conn = Arc::new(crate::dap::session_entry::ActiveConnection {
            wire: crate::dap::session_entry::DapWireClient::spawn(
                Box::new(cr),
                Box::new(cw),
                event_tx,
            ),
            guard: crate::dap::BridgeGuard::new(),
            supports_terminate: false,
            supports_set_variable: false,
            exception_filters: Vec::new(),
            attached: true,
        });

        let mgr = crate::dap::DapManager::new(dir.path().join(".otto-dap"));
        let req = crate::types::IdeStartDebugReq {
            target: IdeTargetSpec::local(dir.path().to_string_lossy().into_owned()),
            language: "rust".into(),
            ..Default::default()
        };
        let entry = crate::dap::session_entry::SessionEntry::new(
            1,
            (
                "dbg_mgr_step".into(),
                "Attach app".into(),
                "rust".into(),
                "lldb-dap".into(),
            ),
            Vec::new(),
            req,
            crate::dap::DapStartContext::default(),
        );
        *entry.conn.write().unwrap() = Some(conn);
        entry.mutate_and_broadcast(|snap| {
            snap.state = crate::types::IdeDebugState::Paused;
            snap.stop_seq = 1;
            snap.active_thread_id = Some(1);
            snap.stack_frames = vec![IdeStackFrame {
                id: 1,
                name: "run".into(),
                path: Some(app_rs.to_string_lossy().into_owned()),
                line: 2,
                column: 1,
                instruction_pointer_reference: None,
            }];
        });
        mgr.sessions.insert("dbg_mgr_step".into(), entry);

        // Attach stale fingerprint WITHOUT pre-running verify_session_source_binding
        // (simulating Step Over racing while verification is still pending).
        mgr.set_session_build_fingerprint(
            "dbg_mgr_step",
            BuildArtifactFingerprint {
                artifact_path: Some(dir.path().join("app").to_string_lossy().into_owned()),
                built_revision: Some(rev1.clone()),
                is_attach: true,
                ..BuildArtifactFingerprint::default()
            },
        )
        .expect("set fingerprint");

        let step_req = crate::types::IdeDebugCommandReq {
            action: crate::types::IdeDebugAction::StepOver,
            thread_id: Some(1),
            frame_id: None,
            path: None,
            line: None,
        };
        let err = mgr
            .command("dbg_mgr_step", step_req.clone())
            .await
            .expect_err("Step Over must block before verification / ack");
        assert!(
            err.to_string().contains("stale_source_binding"),
            "expected stale_source_binding conflict, got: {err}"
        );
        assert_eq!(
            next_requests.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "DAP 'next' must NOT be dispatched while stale source is unacknowledged"
        );
        assert_eq!(
            mgr.get_session("dbg_mgr_step").unwrap().state,
            crate::types::IdeDebugState::Paused,
            "session must remain Paused when Step Over is blocked"
        );

        // User inspects the matching git revision, then acknowledges and steps.
        let matching = mgr
            .read_matching_source_revision("dbg_mgr_step", "app.rs", &rev1)
            .await
            .expect("matching revision readable");
        assert_eq!(matching, rev1_src);

        mgr.acknowledge_stale_source_binding("dbg_mgr_step")
            .expect("ack stale source");

        let after_step = mgr
            .command("dbg_mgr_step", step_req)
            .await
            .expect("Step Over must proceed after acknowledgement");
        assert_eq!(after_step.state, crate::types::IdeDebugState::Running);
        assert_eq!(
            next_requests.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "DAP 'next' must be dispatched once acknowledged"
        );

        srv.abort();
    }
}
