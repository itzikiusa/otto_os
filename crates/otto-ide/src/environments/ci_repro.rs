//! Reproduce a failed CI invocation locally with a reviewed environment mapping (OT-17.01).
//!
//! Imports a failing CI job fixture (GitHub Actions, Jenkins, GitLab, or generic),
//! maps its command, working directory, git revision, required SDK/toolchain,
//! companion services, and environment variables into a reviewable local
//! [`IdeRunConfig`] plan. Secret and redacted variables are never guessed or
//! silently invented — they are surfaced independently as [`SecretBindingRequest`]
//! items for explicit human review before saving or executing.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use otto_core::{Error, Result};
use otto_state::DbPool;
use serde::{Deserialize, Serialize};

use super::db_store::{
    is_dangerous_loader_env_key, is_reserved_internal_env_key, is_valid_env_key,
};
use super::EnvironmentManager;
use crate::types::{
    IdeDetectedSdk, IdeEcosystemKind, IdeProjectEnvironment, IdeRunConfig, IdeRunnerKind,
    IdeTargetSpec,
};

// ---------------------------------------------------------------------------
// Input Fixture Model
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CiProvider {
    GitHubActions,
    Jenkins,
    GitLab,
    #[default]
    Generic,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiToolchainSpec {
    pub ecosystem: IdeEcosystemKind,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiEnvVarInput {
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default)]
    pub redacted: bool,
    #[serde(default)]
    pub secret: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiServiceRequirement {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_key: Option<String>,
}

/// Normalized representation of a failing CI job imported for local reproduction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiJobFixture {
    #[serde(default)]
    pub provider: CiProvider,
    pub job_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Raw command invocation (e.g. `"cargo test -p api -- --nocapture"`).
    pub command: String,
    /// Optional pre-tokenized arguments. When empty, arguments are parsed from `command`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub toolchains: Vec<CiToolchainSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env_vars: Vec<CiEnvVarInput>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub services: Vec<CiServiceRequirement>,
}

/// Parse a failing CI job fixture from JSON.
pub fn parse_ci_job_fixture_json(raw: &str) -> Result<CiJobFixture> {
    let fixture: CiJobFixture = serde_json::from_str(raw)
        .map_err(|e| Error::Invalid(format!("invalid CI job fixture JSON: {e}")))?;
    if fixture.job_name.trim().is_empty() {
        return Err(Error::Invalid(
            "CI job fixture 'job_name' is required".into(),
        ));
    }
    if fixture.command.trim().is_empty() {
        return Err(Error::Invalid(
            "CI job fixture 'command' is required".into(),
        ));
    }
    Ok(fixture)
}

// ---------------------------------------------------------------------------
// Local Context Model
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalServiceEndpoint {
    pub name: String,
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    pub reachable: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LocalReproContext {
    pub workspace_root: PathBuf,
    pub current_revision: Option<String>,
    pub dirty_worktree: bool,
    pub project_env: IdeProjectEnvironment,
    pub detected_sdks: Vec<IdeDetectedSdk>,
    /// Key names already stored in the project Keychain (values are never read here).
    pub available_local_secrets: BTreeSet<String>,
    pub available_services: Vec<LocalServiceEndpoint>,
}

impl LocalReproContext {
    /// Inspect a local workspace root for git revision / dirty status and seed
    /// available Keychain secret keys from `project_env`.
    pub fn from_local_workspace(
        workspace_root: impl Into<PathBuf>,
        project_env: IdeProjectEnvironment,
        detected_sdks: Vec<IdeDetectedSdk>,
        available_services: Vec<LocalServiceEndpoint>,
    ) -> Self {
        let root = workspace_root.into();
        let (current_revision, dirty_worktree) = probe_git_revision_sync(&root);
        let mut available_local_secrets = BTreeSet::new();
        for entry in &project_env.env_vars {
            if entry.secret && entry.has_secret {
                available_local_secrets.insert(entry.key.clone());
            }
        }
        Self {
            workspace_root: root,
            current_revision,
            dirty_worktree,
            project_env,
            detected_sdks,
            available_local_secrets,
            available_services,
        }
    }
}

// ---------------------------------------------------------------------------
// Output Plan & Review Models
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum RevisionMatchStatus {
    Matched {
        revision: String,
    },
    DirtyWorktree {
        revision: String,
    },
    Mismatch {
        expected: String,
        actual: String,
        dirty_worktree: bool,
        checkout_command: String,
    },
    Unknown {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        actual: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolchainMatchStatus {
    Exact,
    CompatibleMinor,
    VersionMismatch,
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolchainMatch {
    pub ecosystem: IdeEcosystemKind,
    pub requested_version: String,
    pub status: ToolchainMatchStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_path: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceAvailabilityStatus {
    Available,
    Unavailable,
    PortMismatch,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceCheck {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_port: Option<u16>,
    pub status: ServiceAvailabilityStatus,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvMappingDisposition {
    Mapped,
    SecretBindingRequired,
    MissingValue,
    SkippedCiInternal,
    BlockedDangerous,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewedEnvMapping {
    pub key: String,
    pub disposition: EnvMappingDisposition,
    /// Only populated for safe, non-secret `Mapped` variables.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mapped_value: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecretBindingMode {
    /// A secret with this key already exists in the project's Keychain; user must
    /// explicitly confirm binding it to this CI repro run.
    ConfirmExistingKeychain,
    /// No local Keychain secret matches this key; user must bind a Keychain entry,
    /// supply a runtime value, or explicitly waive it.
    RequestNewBinding,
}

/// Independent secret binding request surfaced for human review before running.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretBindingRequest {
    pub key: String,
    pub already_in_keychain: bool,
    pub mode: SecretBindingMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_hint: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CiReproBlockerKind {
    SecretBindingPending,
    MissingEnvValue,
    UnavailableService,
    MissingToolchain,
    ToolchainMismatch,
    RevisionMismatch,
    UnsafeWorkingDir,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiReproBlocker {
    pub kind: CiReproBlockerKind,
    pub subject: String,
    pub message: String,
}

/// Complete reviewable plan mapping a failed CI job onto a local `IdeRunConfig`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiReproPlan {
    pub provider: CiProvider,
    pub job_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Draft local run configuration. Contains ONLY safe, non-secret env vars.
    pub run_config: IdeRunConfig,
    pub revision_status: RevisionMatchStatus,
    pub toolchain_matches: Vec<ToolchainMatch>,
    pub service_checks: Vec<ServiceCheck>,
    pub env_mappings: Vec<ReviewedEnvMapping>,
    /// Secret bindings requested independently of plain env vars.
    pub secret_bindings: Vec<SecretBindingRequest>,
    pub blocking_issues: Vec<CiReproBlocker>,
    pub warnings: Vec<String>,
    pub ready_to_run: bool,
}

/// How a human reviewer resolved one [`SecretBindingRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum SecretBindingResolution {
    /// Bind the already-stored Keychain secret under `keychain_key` (defaults to the var name).
    BindKeychain {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        keychain_key: Option<String>,
    },
    /// Supply an ephemeral runtime-only value (never persisted into `IdeRunConfig.env_overrides`).
    ProvideRuntimeOnly { value: String },
    /// Explicitly omit this secret (e.g. mocked out locally).
    Omit { reason: String },
}

/// Explicit human review decisions applied to a [`CiReproPlan`] before saving or launching.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiReproReviewDecision {
    #[serde(default)]
    pub secret_resolutions: BTreeMap<String, SecretBindingResolution>,
    /// Explicit values for `MissingValue` non-secret env vars.
    #[serde(default)]
    pub supplied_env_values: BTreeMap<String, String>,
    /// Non-secret missing env vars explicitly waived by the reviewer.
    #[serde(default)]
    pub omitted_env_keys: BTreeSet<String>,
    /// Blocker kinds explicitly acknowledged by the reviewer (e.g. `RevisionMismatch`,
    /// `UnavailableService`, `ToolchainMismatch`) to proceed despite drift.
    #[serde(default)]
    pub acknowledged_blockers: BTreeSet<CiReproBlockerKind>,
    /// Optional explicit local SDK path override chosen during review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub override_sdk_path: Option<String>,
}

/// Finalized output of human review. Secret values stay strictly separated from
/// `run_config.env_overrides` so persisting `run_config` can never leak credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedReproLaunch {
    pub run_config: IdeRunConfig,
    /// Map of env var key -> Keychain secret key to resolve at launch time.
    pub keychain_secret_bindings: BTreeMap<String, String>,
    /// Runtime-only secret values provided for a single execution (not persisted).
    pub runtime_only_secrets: BTreeMap<String, String>,
}

// ---------------------------------------------------------------------------
// Core Mapper Implementation
// ---------------------------------------------------------------------------

/// Map a failed CI job fixture into a reviewable local [`CiReproPlan`].
pub fn map_ci_job_to_local_repro(
    fixture: &CiJobFixture,
    ctx: &LocalReproContext,
) -> Result<CiReproPlan> {
    if fixture.job_name.trim().is_empty() {
        return Err(Error::Invalid("CI job name cannot be empty".into()));
    }
    if fixture.command.trim().is_empty() {
        return Err(Error::Invalid("CI command cannot be empty".into()));
    }

    let mut blocking_issues = Vec::new();
    let mut warnings = Vec::new();

    // 1. Parse command, inline env prefixes, and runner kind.
    let parsed_cmd = parse_ci_command(&fixture.command, &fixture.args)?;

    // 2. Map working directory safely inside workspace_root.
    let mapped_cwd = match fixture.working_dir.as_deref().map(str::trim) {
        Some(raw) if !raw.is_empty() => match resolve_ci_working_dir(&ctx.workspace_root, raw) {
            Ok(dir) => Some(dir),
            Err(reason) => {
                blocking_issues.push(CiReproBlocker {
                    kind: CiReproBlockerKind::UnsafeWorkingDir,
                    subject: raw.to_string(),
                    message: reason,
                });
                None
            }
        },
        _ => None,
    };

    // 3. Check git revision parity.
    let revision_status = evaluate_revision(
        fixture.revision.as_deref(),
        ctx.current_revision.as_deref(),
        ctx.dirty_worktree,
    );
    match &revision_status {
        RevisionMatchStatus::Mismatch {
            expected,
            actual,
            checkout_command,
            ..
        } => {
            blocking_issues.push(CiReproBlocker {
                kind: CiReproBlockerKind::RevisionMismatch,
                subject: expected.clone(),
                message: format!(
                    "Workspace HEAD ({actual}) differs from failing CI revision ({expected}); run `{checkout_command}` or acknowledge drift."
                ),
            });
        }
        RevisionMatchStatus::DirtyWorktree { revision } => {
            warnings.push(format!(
                "Workspace matches CI revision {revision} but has uncommitted local changes."
            ));
        }
        RevisionMatchStatus::Unknown {
            expected: Some(exp),
            actual: None,
        } => {
            warnings.push(format!(
                "Could not verify local git revision against CI revision {exp}."
            ));
        }
        _ => {}
    }

    // 4. Merge explicit env vars + inline command env assignments, classify secrets & missing vars.
    let mut combined_env = fixture.env_vars.clone();
    for (k, v) in &parsed_cmd.inline_env {
        if !combined_env.iter().any(|e| e.key == *k) {
            combined_env.push(CiEnvVarInput {
                key: k.clone(),
                value: Some(v.clone()),
                redacted: false,
                secret: false,
                source_hint: Some("inline command prefix".into()),
            });
        }
    }

    let mut safe_env_overrides = BTreeMap::new();
    let mut env_mappings = Vec::new();
    let mut secret_bindings = Vec::new();
    let mut seen_keys = BTreeSet::new();

    for entry in &combined_env {
        let key = entry.key.trim().to_string();
        if key.is_empty() || !seen_keys.insert(key.clone()) {
            continue;
        }
        if !is_valid_env_key(&key) {
            warnings.push(format!(
                "Ignored invalid environment variable name '{key}'."
            ));
            continue;
        }
        if is_reserved_internal_env_key(&key) || is_dangerous_loader_env_key(&key) {
            env_mappings.push(ReviewedEnvMapping {
                key: key.clone(),
                disposition: EnvMappingDisposition::BlockedDangerous,
                mapped_value: None,
                reason: format!(
                    "Stripped '{key}' because loader/toolchain hook env vars cannot be imported automatically from CI."
                ),
            });
            warnings.push(format!(
                "Blocked dangerous/reserved CI env var '{key}' from automatic mapping."
            ));
            continue;
        }

        let trimmed_val = entry.value.as_deref().map(str::trim);
        let value_looks_redacted = trimmed_val.is_some_and(looks_like_redacted_placeholder);
        let key_looks_secret = looks_like_secret_key(&key);
        let value_has_embedded_creds = trimmed_val.is_some_and(url_has_embedded_credentials);

        if is_ci_runner_internal_key(&key) {
            if entry.secret || key_looks_secret {
                let already = ctx.available_local_secrets.contains(&key);
                let mode = if already {
                    SecretBindingMode::ConfirmExistingKeychain
                } else {
                    SecretBindingMode::RequestNewBinding
                };
                let reason = format!(
                    "CI runner credential '{key}' is not copied from CI; bind a local token explicitly if the command requires it."
                );
                env_mappings.push(ReviewedEnvMapping {
                    key: key.clone(),
                    disposition: EnvMappingDisposition::SecretBindingRequired,
                    mapped_value: None,
                    reason: reason.clone(),
                });
                secret_bindings.push(SecretBindingRequest {
                    key: key.clone(),
                    already_in_keychain: already,
                    mode,
                    source_hint: entry.source_hint.clone(),
                    reason: reason.clone(),
                });
                blocking_issues.push(CiReproBlocker {
                    kind: CiReproBlockerKind::SecretBindingPending,
                    subject: key,
                    message: reason,
                });
            } else {
                env_mappings.push(ReviewedEnvMapping {
                    key: key.clone(),
                    disposition: EnvMappingDisposition::SkippedCiInternal,
                    mapped_value: None,
                    reason: "CI runner internal metadata variable omitted from local run config."
                        .into(),
                });
            }
            continue;
        }

        if entry.secret
            || entry.redacted
            || value_looks_redacted
            || key_looks_secret
            || value_has_embedded_creds
        {
            let already = ctx.available_local_secrets.contains(&key);
            let mode = if already {
                SecretBindingMode::ConfirmExistingKeychain
            } else {
                SecretBindingMode::RequestNewBinding
            };
            let reason = if entry.redacted || value_looks_redacted {
                format!(
                    "CI redacted '{key}'; bind an existing local Keychain secret or supply a value during review."
                )
            } else if value_has_embedded_creds {
                format!(
                    "'{key}' contains embedded URL credentials; bind it independently as a secret rather than plain config."
                )
            } else {
                format!(
                    "'{key}' is classified as a secret; confirm Keychain binding or provide a runtime value before running."
                )
            };
            env_mappings.push(ReviewedEnvMapping {
                key: key.clone(),
                disposition: EnvMappingDisposition::SecretBindingRequired,
                mapped_value: None,
                reason: reason.clone(),
            });
            secret_bindings.push(SecretBindingRequest {
                key: key.clone(),
                already_in_keychain: already,
                mode,
                source_hint: entry.source_hint.clone(),
                reason: reason.clone(),
            });
            blocking_issues.push(CiReproBlocker {
                kind: CiReproBlockerKind::SecretBindingPending,
                subject: key,
                message: reason,
            });
            continue;
        }

        match entry.value.as_ref() {
            Some(val) if !val.is_empty() => {
                safe_env_overrides.insert(key.clone(), val.clone());
                env_mappings.push(ReviewedEnvMapping {
                    key,
                    disposition: EnvMappingDisposition::Mapped,
                    mapped_value: Some(val.clone()),
                    reason: "Copied non-secret CI value into local run configuration.".into(),
                });
            }
            _ => {
                let reason = format!(
                    "CI env var '{key}' has no value in the imported fixture; supply a local value or waive it during review."
                );
                env_mappings.push(ReviewedEnvMapping {
                    key: key.clone(),
                    disposition: EnvMappingDisposition::MissingValue,
                    mapped_value: None,
                    reason: reason.clone(),
                });
                blocking_issues.push(CiReproBlocker {
                    kind: CiReproBlockerKind::MissingEnvValue,
                    subject: key,
                    message: reason,
                });
            }
        }
    }

    // 5. Match toolchains / SDKs (explicit + inferred from CI env vars).
    let effective_toolchains = collect_toolchain_specs(fixture, &combined_env);
    let mut toolchain_matches = Vec::with_capacity(effective_toolchains.len());
    let mut primary_sdk_path: Option<String> = None;
    let mut primary_toolchain_id: Option<String> = None;

    for spec in &effective_toolchains {
        let m = match_toolchain(spec, &ctx.detected_sdks, &ctx.project_env);
        match m.status {
            ToolchainMatchStatus::Exact | ToolchainMatchStatus::CompatibleMinor => {
                if primary_sdk_path.is_none() {
                    primary_sdk_path = m.matched_path.clone();
                    primary_toolchain_id = Some(format!(
                        "{}:{}",
                        m.ecosystem.as_str(),
                        m.matched_version.as_deref().unwrap_or(&m.requested_version)
                    ));
                }
            }
            ToolchainMatchStatus::VersionMismatch => {
                blocking_issues.push(CiReproBlocker {
                    kind: CiReproBlockerKind::ToolchainMismatch,
                    subject: format!("{} {}", m.ecosystem.as_str(), m.requested_version),
                    message: m.message.clone(),
                });
            }
            ToolchainMatchStatus::Missing => {
                blocking_issues.push(CiReproBlocker {
                    kind: CiReproBlockerKind::MissingToolchain,
                    subject: format!("{} {}", m.ecosystem.as_str(), m.requested_version),
                    message: m.message.clone(),
                });
            }
        }
        toolchain_matches.push(m);
    }

    // 6. Check required companion services (explicit + inferred from env URLs).
    let effective_services = collect_service_requirements(fixture, &combined_env);
    let mut service_checks = Vec::with_capacity(effective_services.len());
    for svc in &effective_services {
        let check = check_service_availability(svc, &ctx.available_services);
        if check.status != ServiceAvailabilityStatus::Available {
            blocking_issues.push(CiReproBlocker {
                kind: CiReproBlockerKind::UnavailableService,
                subject: check.name.clone(),
                message: check.message.clone(),
            });
        }
        service_checks.push(check);
    }

    let run_config = IdeRunConfig {
        id: String::new(),
        name: format!("CI Repro: {}", fixture.job_name.trim()),
        runner: parsed_cmd.runner,
        command: Some(parsed_cmd.program),
        args: parsed_cmd.args,
        cwd: mapped_cwd,
        env_overrides: safe_env_overrides,
        inherit_shell_env: true,
        sdk_path: primary_sdk_path,
        toolchain_id: primary_toolchain_id,
        test_filter: parsed_cmd.test_filter,
        ..IdeRunConfig::default()
    };

    let ready_to_run = blocking_issues.is_empty();

    Ok(CiReproPlan {
        provider: fixture.provider,
        job_name: fixture.job_name.clone(),
        run_id: fixture.run_id.clone(),
        url: fixture.url.clone(),
        run_config,
        revision_status,
        toolchain_matches,
        service_checks,
        env_mappings,
        secret_bindings,
        blocking_issues,
        warnings,
        ready_to_run,
    })
}

/// Validate explicit human review decisions against a [`CiReproPlan`] and produce
/// a [`ResolvedReproLaunch`] whose `run_config` is safe to persist without secrets.
pub fn apply_reviewed_bindings(
    plan: &CiReproPlan,
    review: &CiReproReviewDecision,
) -> Result<ResolvedReproLaunch> {
    let mut unresolved = Vec::new();
    let mut keychain_secret_bindings = BTreeMap::new();
    let mut runtime_only_secrets = BTreeMap::new();

    // 1. Every requested secret binding must be explicitly resolved by the human reviewer.
    for req in &plan.secret_bindings {
        match review.secret_resolutions.get(&req.key) {
            Some(SecretBindingResolution::BindKeychain { keychain_key }) => {
                let target_key = keychain_key
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&req.key);
                if target_key == req.key && !req.already_in_keychain {
                    unresolved.push(format!(
                        "secret '{}' cannot bind default Keychain entry because none exists locally",
                        req.key
                    ));
                } else {
                    keychain_secret_bindings.insert(req.key.clone(), target_key.to_string());
                }
            }
            Some(SecretBindingResolution::ProvideRuntimeOnly { value }) => {
                if value.is_empty() || looks_like_redacted_placeholder(value) {
                    unresolved.push(format!(
                        "secret '{}' runtime value cannot be empty or a redacted placeholder",
                        req.key
                    ));
                } else {
                    runtime_only_secrets.insert(req.key.clone(), value.clone());
                }
            }
            Some(SecretBindingResolution::Omit { .. }) => {}
            None => {
                unresolved.push(format!(
                    "secret '{}' still requires explicit binding",
                    req.key
                ));
            }
        }
    }

    // 2. Every non-secret MissingValue env var must be supplied or explicitly omitted.
    let mut run_config = plan.run_config.clone();
    for mapping in &plan.env_mappings {
        if mapping.disposition != EnvMappingDisposition::MissingValue {
            continue;
        }
        if let Some(val) = review.supplied_env_values.get(&mapping.key) {
            if !val.is_empty() {
                run_config
                    .env_overrides
                    .insert(mapping.key.clone(), val.clone());
                continue;
            }
        }
        if review.omitted_env_keys.contains(&mapping.key) {
            continue;
        }
        unresolved.push(format!(
            "missing env var '{}' must be supplied or explicitly omitted",
            mapping.key
        ));
    }

    // Ensure no secret key ever sneaks into plain persisted env_overrides.
    for req in &plan.secret_bindings {
        run_config.env_overrides.remove(&req.key);
    }

    if let Some(override_sdk) = review
        .override_sdk_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        run_config.sdk_path = Some(override_sdk.to_string());
    }

    // 3. Remaining non-env blockers must be resolved (e.g. override SDK) or acknowledged.
    for blocker in &plan.blocking_issues {
        match blocker.kind {
            CiReproBlockerKind::SecretBindingPending | CiReproBlockerKind::MissingEnvValue => {
                // Validated per-key above.
            }
            CiReproBlockerKind::MissingToolchain | CiReproBlockerKind::ToolchainMismatch => {
                let overridden = review
                    .override_sdk_path
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty());
                if !overridden && !review.acknowledged_blockers.contains(&blocker.kind) {
                    unresolved.push(format!(
                        "toolchain blocker '{}' requires an SDK override or acknowledgement",
                        blocker.subject
                    ));
                }
            }
            CiReproBlockerKind::UnsafeWorkingDir => {
                unresolved.push(format!(
                    "unsafe CI working directory '{}' cannot be bypassed",
                    blocker.subject
                ));
            }
            other => {
                if !review.acknowledged_blockers.contains(&other) {
                    unresolved.push(format!(
                        "{:?} blocker '{}' requires resolution or explicit acknowledgement",
                        other, blocker.subject
                    ));
                }
            }
        }
    }

    if !unresolved.is_empty() {
        return Err(Error::Invalid(format!(
            "CI repro review incomplete: {}",
            unresolved.join("; ")
        )));
    }

    Ok(ResolvedReproLaunch {
        run_config,
        keychain_secret_bindings,
        runtime_only_secrets,
    })
}

// ---------------------------------------------------------------------------
// EnvironmentManager Integration
// ---------------------------------------------------------------------------

impl EnvironmentManager {
    /// Plan a local reproduction run configuration from an imported failing CI fixture.
    pub fn plan_ci_repro(
        &self,
        target: &IdeTargetSpec,
        fixture: &CiJobFixture,
        project_env: IdeProjectEnvironment,
        detected_sdks: Vec<IdeDetectedSdk>,
        available_services: Vec<LocalServiceEndpoint>,
    ) -> Result<CiReproPlan> {
        target.validate()?;
        let ctx = LocalReproContext::from_local_workspace(
            &target.root,
            project_env,
            detected_sdks,
            available_services,
        );
        map_ci_job_to_local_repro(fixture, &ctx)
    }

    /// Validate a reviewed CI repro plan and persist the sanitized `IdeRunConfig`
    /// (with secret values stripped from `env_overrides`) for `target`.
    pub async fn save_reviewed_ci_repro(
        &self,
        pool: &DbPool,
        target: &IdeTargetSpec,
        plan: &CiReproPlan,
        review: &CiReproReviewDecision,
        caller_is_root: bool,
    ) -> Result<ResolvedReproLaunch> {
        let mut resolved = apply_reviewed_bindings(plan, review)?;
        let saved = self
            .upsert_run_config_parts_for_user(pool, target, resolved.run_config, caller_is_root)
            .await?;
        resolved.run_config = saved;
        Ok(resolved)
    }
}

// ---------------------------------------------------------------------------
// Parsing, Classification & Matching Helpers
// ---------------------------------------------------------------------------

struct ParsedCiCommand {
    runner: IdeRunnerKind,
    program: String,
    args: Vec<String>,
    inline_env: Vec<(String, String)>,
    test_filter: Option<String>,
}

fn parse_ci_command(raw_cmd: &str, explicit_args: &[String]) -> Result<ParsedCiCommand> {
    let first_non_empty = raw_cmd
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .ok_or_else(|| Error::Invalid("CI command contains no executable line".into()))?;

    let is_multiline_script = raw_cmd
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .count()
        > 1;

    if is_multiline_script && explicit_args.is_empty() {
        return Ok(ParsedCiCommand {
            runner: IdeRunnerKind::Shell,
            program: "sh".into(),
            args: vec!["-lc".into(), raw_cmd.trim().to_string()],
            inline_env: Vec::new(),
            test_filter: None,
        });
    }

    let mut tokens = if !explicit_args.is_empty() {
        let mut t = vec![first_non_empty.to_string()];
        t.extend(explicit_args.iter().cloned());
        t
    } else {
        shell_words::split(first_non_empty)
            .unwrap_or_else(|_| vec!["sh".into(), "-lc".into(), first_non_empty.to_string()])
    };

    let mut inline_env = Vec::new();
    while let Some(first) = tokens.first() {
        if let Some((k, v)) = parse_inline_env_assignment(first) {
            inline_env.push((k, v));
            tokens.remove(0);
        } else {
            break;
        }
    }

    if tokens.is_empty() {
        return Err(Error::Invalid(
            "CI command only contained environment variable assignments".into(),
        ));
    }

    let program = tokens.remove(0);
    let args = tokens;
    let (runner, test_filter) = infer_runner_and_filter(&program, &args);

    Ok(ParsedCiCommand {
        runner,
        program,
        args,
        inline_env,
        test_filter,
    })
}

fn parse_inline_env_assignment(token: &str) -> Option<(String, String)> {
    let (k, v) = token.split_once('=')?;
    if !is_valid_env_key(k) {
        return None;
    }
    Some((k.to_string(), v.to_string()))
}

fn infer_runner_and_filter(program: &str, args: &[String]) -> (IdeRunnerKind, Option<String>) {
    let bin = Path::new(program)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(program)
        .to_ascii_lowercase();
    let sub = args.first().map(|s| s.to_ascii_lowercase());

    match bin.as_str() {
        "cargo" => match sub.as_deref() {
            Some("test") => {
                let filter = args.iter().skip(1).find(|a| !a.starts_with('-')).cloned();
                (IdeRunnerKind::CargoTest, filter)
            }
            Some("nextest") => {
                // `cargo nextest ...` uses its own subcommand grammar (`cargo nextest run ...`),
                // whereas `CargoTest` prepends `test`. Keep `Custom` so the exact `nextest` argv
                // is preserved verbatim when built into the final launch command.
                (IdeRunnerKind::Custom, None)
            }
            Some("run") => (IdeRunnerKind::CargoRun, None),
            _ => (IdeRunnerKind::Custom, None),
        },
        "go" => match sub.as_deref() {
            Some("test") => {
                let filter = find_flag_value(args, "-run");
                (IdeRunnerKind::GoTest, filter)
            }
            Some("build") => (IdeRunnerKind::GoBuild, None),
            Some("run") => (IdeRunnerKind::GoRun, None),
            _ => (IdeRunnerKind::Custom, None),
        },
        "pytest" => (IdeRunnerKind::Pytest, find_flag_value(args, "-k")),
        "python" | "python3" => {
            if args.windows(2).any(|w| w[0] == "-m" && w[1] == "pytest") {
                (IdeRunnerKind::Pytest, find_flag_value(args, "-k"))
            } else {
                (IdeRunnerKind::Python, None)
            }
        }
        "mvn" | "mvnw" => (IdeRunnerKind::Maven, find_d_prop(args, "-Dtest=")),
        "gradle" | "gradlew" => (IdeRunnerKind::Gradle, find_flag_value(args, "--tests")),
        "npm" | "pnpm" | "yarn" | "bun" => {
            if args.iter().any(|a| a.contains("vitest")) {
                (IdeRunnerKind::Vitest, None)
            } else if args.iter().any(|a| a.contains("jest")) {
                (IdeRunnerKind::Jest, None)
            } else if args.iter().any(|a| a.contains("playwright")) {
                (IdeRunnerKind::Playwright, None)
            } else {
                (IdeRunnerKind::Npm, None)
            }
        }
        "npx" => {
            if args.first().is_some_and(|a| a == "vitest") {
                (IdeRunnerKind::Vitest, None)
            } else if args.first().is_some_and(|a| a == "jest") {
                (IdeRunnerKind::Jest, None)
            } else if args.first().is_some_and(|a| a == "playwright") {
                (IdeRunnerKind::Playwright, None)
            } else {
                (IdeRunnerKind::Npm, None)
            }
        }
        "node" => (IdeRunnerKind::Node, None),
        "dotnet" => match sub.as_deref() {
            Some("test") => (IdeRunnerKind::DotnetTest, find_flag_value(args, "--filter")),
            Some("build") => (IdeRunnerKind::DotnetBuild, None),
            Some("run") => (IdeRunnerKind::DotnetRun, None),
            _ => (IdeRunnerKind::Custom, None),
        },
        "zig" => match sub.as_deref() {
            Some("test") => (IdeRunnerKind::ZigTest, None),
            Some("build") => (IdeRunnerKind::ZigBuild, None),
            Some("run") => (IdeRunnerKind::ZigRun, None),
            _ => (IdeRunnerKind::Custom, None),
        },
        "sh" | "bash" | "zsh" => (IdeRunnerKind::Shell, None),
        _ => (IdeRunnerKind::Custom, None),
    }
}

fn find_flag_value(args: &[String], flag: &str) -> Option<String> {
    let prefix = format!("{flag}=");
    for (idx, a) in args.iter().enumerate() {
        if let Some(rest) = a.strip_prefix(&prefix) {
            return Some(rest.to_string());
        }
        if a == flag {
            if let Some(next) = args.get(idx + 1) {
                return Some(next.clone());
            }
        }
    }
    None
}

fn find_d_prop(args: &[String], prefix: &str) -> Option<String> {
    args.iter()
        .find_map(|a| a.strip_prefix(prefix).map(str::to_string))
}

fn resolve_ci_working_dir(workspace_root: &Path, raw: &str) -> std::result::Result<String, String> {
    let stripped = strip_known_ci_workspace_prefix(raw);
    let rel = Path::new(&stripped);
    if rel.is_absolute() {
        if let Ok(inside) = rel.strip_prefix(workspace_root) {
            return Ok(workspace_root.join(inside).to_string_lossy().into_owned());
        }
        return Err(format!(
            "CI working directory '{raw}' points outside local workspace '{}'",
            workspace_root.display()
        ));
    }
    for comp in rel.components() {
        if matches!(comp, Component::ParentDir) {
            return Err(format!(
                "CI working directory '{raw}' contains parent traversal '..'"
            ));
        }
    }
    if stripped.is_empty() || stripped == "." {
        Ok(workspace_root.to_string_lossy().into_owned())
    } else {
        Ok(workspace_root.join(rel).to_string_lossy().into_owned())
    }
}

fn strip_known_ci_workspace_prefix(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    for prefix in ["/github/workspace/", "/workspace/"] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return rest.to_string();
        }
    }
    if trimmed == "/github/workspace" || trimmed == "/workspace" {
        return String::new();
    }
    // GitHub Actions hosted runners `/home/runner/work/<repo>/<repo>/sub/dir`
    // and `/Users/runner/work/<repo>/<repo>/sub/dir` and `/__w/<repo>/<repo>/sub/dir`
    for prefix in ["/__w/", "/home/runner/work/", "/Users/runner/work/"] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            let mut parts = rest.splitn(3, '/');
            let _repo1 = parts.next();
            let _repo2 = parts.next();
            return parts.next().unwrap_or("").to_string();
        }
    }
    // GitLab CI `/builds/<group>/<repo>/sub/dir`
    if let Some(rest) = trimmed.strip_prefix("/builds/") {
        let mut parts = rest.splitn(3, '/');
        let _group = parts.next();
        let _repo = parts.next();
        return parts.next().unwrap_or("").to_string();
    }
    trimmed.to_string()
}

fn evaluate_revision(
    expected: Option<&str>,
    actual: Option<&str>,
    dirty_worktree: bool,
) -> RevisionMatchStatus {
    let exp = expected.map(str::trim).filter(|s| !s.is_empty());
    let act = actual.map(str::trim).filter(|s| !s.is_empty());
    match (exp, act) {
        (Some(e), Some(a)) => {
            let el = e.to_ascii_lowercase();
            let al = a.to_ascii_lowercase();
            let matched = el == al || al.starts_with(&el) || el.starts_with(&al);
            if matched {
                if dirty_worktree {
                    RevisionMatchStatus::DirtyWorktree {
                        revision: a.to_string(),
                    }
                } else {
                    RevisionMatchStatus::Matched {
                        revision: a.to_string(),
                    }
                }
            } else {
                let short_exp = &e[..e.len().min(12)];
                RevisionMatchStatus::Mismatch {
                    expected: e.to_string(),
                    actual: a.to_string(),
                    dirty_worktree,
                    checkout_command: format!("git checkout --detach {short_exp}"),
                }
            }
        }
        (e, a) => RevisionMatchStatus::Unknown {
            expected: e.map(str::to_string),
            actual: a.map(str::to_string),
        },
    }
}

#[allow(clippy::disallowed_methods)] // sync helper invoked from blocking / unit contexts
fn probe_git_revision_sync(root: &Path) -> (Option<String>, bool) {
    if !root.exists() {
        return (None, false);
    }
    let rev = otto_git_cmd::hardened_std_command()
        .args(["rev-parse", "HEAD"])
        .current_dir(root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty());
    let dirty = otto_git_cmd::hardened_std_command()
        .args(["status", "--porcelain"])
        .current_dir(root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .is_some_and(|o| !String::from_utf8_lossy(&o.stdout).trim().is_empty());
    (rev, dirty)
}

fn is_ci_runner_internal_key(key: &str) -> bool {
    let u = key.to_ascii_uppercase();
    matches!(
        u.as_str(),
        "CI" | "GITHUB_ACTIONS"
            | "GITHUB_WORKSPACE"
            | "GITHUB_SHA"
            | "GITHUB_REF"
            | "GITHUB_RUN_ID"
            | "GITHUB_RUN_NUMBER"
            | "GITHUB_ACTOR"
            | "GITHUB_REPOSITORY"
            | "GITHUB_TOKEN"
            | "RUNNER_TEMP"
            | "RUNNER_TOOL_CACHE"
            | "RUNNER_OS"
            | "RUNNER_ARCH"
            | "JENKINS_HOME"
            | "JENKINS_URL"
            | "BUILD_URL"
            | "BUILD_NUMBER"
            | "JOB_NAME"
            | "GITLAB_CI"
            | "CI_JOB_ID"
            | "CI_JOB_TOKEN"
            | "CI_COMMIT_SHA"
            | "CI_PROJECT_DIR"
    )
}

fn looks_like_secret_key(key: &str) -> bool {
    let u = key.to_ascii_uppercase();
    [
        "SECRET",
        "TOKEN",
        "PASSWORD",
        "PASSWD",
        "API_KEY",
        "APIKEY",
        "PRIVATE_KEY",
        "ACCESS_KEY",
        "CLIENT_SECRET",
        "AUTH_KEY",
        "SIGNING_KEY",
        "CREDENTIAL",
        "NPM_TOKEN",
        "PYPI_TOKEN",
        "CARGO_REGISTRY_TOKEN",
        "AWS_SECRET",
        "AWS_SESSION_TOKEN",
        "SSH_PRIVATE_KEY",
        "WEBHOOK_SECRET",
    ]
    .iter()
    .any(|needle| u.contains(needle))
}

fn looks_like_redacted_placeholder(val: &str) -> bool {
    let t = val.trim();
    if t.is_empty() {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    t == "***"
        || t == "****"
        || t.chars().all(|c| c == '*') && t.len() >= 3
        || lower == "[redacted]"
        || lower == "<redacted>"
        || lower == "redacted"
        || lower == "[masked]"
        || lower == "<masked>"
        || lower == "masked"
        || (lower.contains("${{") && lower.contains("secrets."))
        || lower.starts_with("$secret:")
}

fn url_has_embedded_credentials(val: &str) -> bool {
    let Some((_, rest)) = val.split_once("://") else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or("");
    if let Some((userinfo, _host)) = authority.rsplit_once('@') {
        if let Some((_, pass)) = userinfo.split_once(':') {
            return !pass.is_empty();
        }
    }
    false
}

fn collect_toolchain_specs(
    fixture: &CiJobFixture,
    env_vars: &[CiEnvVarInput],
) -> Vec<CiToolchainSpec> {
    let mut specs = fixture.toolchains.clone();
    let mut has_eco: BTreeSet<IdeEcosystemKind> = specs.iter().map(|s| s.ecosystem).collect();

    let env_hints: &[(&str, IdeEcosystemKind)] = &[
        ("RUSTUP_TOOLCHAIN", IdeEcosystemKind::Rust),
        ("RUST_VERSION", IdeEcosystemKind::Rust),
        ("GO_VERSION", IdeEcosystemKind::Go),
        ("GOLANG_VERSION", IdeEcosystemKind::Go),
        ("JAVA_VERSION", IdeEcosystemKind::Java),
        ("NODE_VERSION", IdeEcosystemKind::Node),
        ("PYTHON_VERSION", IdeEcosystemKind::Python),
        ("DOTNET_VERSION", IdeEcosystemKind::Dotnet),
        ("ZIG_VERSION", IdeEcosystemKind::Zig),
    ];

    for (key, eco) in env_hints {
        if has_eco.contains(eco) {
            continue;
        }
        if let Some(val) = env_vars
            .iter()
            .find(|e| e.key.eq_ignore_ascii_case(key))
            .and_then(|e| e.value.as_deref())
            .map(str::trim)
            .filter(|v| !v.is_empty() && !looks_like_redacted_placeholder(v))
        {
            has_eco.insert(*eco);
            specs.push(CiToolchainSpec {
                ecosystem: *eco,
                version: val.to_string(),
                raw_hint: Some(format!("env:{key}")),
            });
        }
    }
    specs
}

fn normalize_semver_digits(raw: &str) -> Vec<u64> {
    let cleaned = raw
        .trim()
        .trim_start_matches('v')
        .trim_start_matches("go")
        .trim_start_matches("jdk-")
        .trim_start_matches("temurin-");
    let head = cleaned.split(['-', '+', ' ']).next().unwrap_or(cleaned);
    head.split('.')
        .filter_map(|part| part.parse::<u64>().ok())
        .collect()
}

fn match_toolchain(
    spec: &CiToolchainSpec,
    detected: &[IdeDetectedSdk],
    project_env: &IdeProjectEnvironment,
) -> ToolchainMatch {
    let req_parts = normalize_semver_digits(&spec.version);
    let candidates: Vec<&IdeDetectedSdk> = detected
        .iter()
        .filter(|sdk| sdk.ecosystem == spec.ecosystem && sdk.valid)
        .collect();

    let mut best_exact: Option<&IdeDetectedSdk> = None;
    let mut best_compat: Option<&IdeDetectedSdk> = None;
    let mut fallback: Option<&IdeDetectedSdk> = None;

    for sdk in &candidates {
        let sdk_parts = normalize_semver_digits(&sdk.version);
        if !req_parts.is_empty() && !sdk_parts.is_empty() {
            if sdk_parts == req_parts
                || (sdk_parts.len() >= req_parts.len()
                    && sdk_parts[..req_parts.len()] == req_parts[..])
            {
                best_exact = Some(sdk);
                break;
            }
            if sdk_parts[0] == req_parts[0]
                && (req_parts.len() == 1 || sdk_parts.get(1).copied().unwrap_or(0) >= req_parts[1])
            {
                best_compat.get_or_insert(sdk);
            }
        } else if sdk.version.eq_ignore_ascii_case(spec.version.trim()) {
            best_exact = Some(sdk);
            break;
        }
        fallback.get_or_insert(sdk);
    }

    if let Some(sdk) = best_exact {
        return ToolchainMatch {
            ecosystem: spec.ecosystem,
            requested_version: spec.version.clone(),
            status: ToolchainMatchStatus::Exact,
            matched_version: Some(sdk.version.clone()),
            matched_path: Some(sdk.home_path.clone()),
            message: format!(
                "Matched {} {} at {}.",
                spec.ecosystem.display_name(),
                sdk.version,
                sdk.home_path
            ),
        };
    }

    if let Some(sdk) = best_compat {
        return ToolchainMatch {
            ecosystem: spec.ecosystem,
            requested_version: spec.version.clone(),
            status: ToolchainMatchStatus::CompatibleMinor,
            matched_version: Some(sdk.version.clone()),
            matched_path: Some(sdk.home_path.clone()),
            message: format!(
                "Using compatible {} {} for CI {} at {}.",
                spec.ecosystem.display_name(),
                sdk.version,
                spec.version,
                sdk.home_path
            ),
        };
    }

    if let Some(sdk) = fallback {
        return ToolchainMatch {
            ecosystem: spec.ecosystem,
            requested_version: spec.version.clone(),
            status: ToolchainMatchStatus::VersionMismatch,
            matched_version: Some(sdk.version.clone()),
            matched_path: Some(sdk.home_path.clone()),
            message: format!(
                "CI requires {} {} but local SDK is {} ({}).",
                spec.ecosystem.display_name(),
                spec.version,
                sdk.version,
                sdk.home_path
            ),
        };
    }

    // Check if project_env explicitly pins a path for this ecosystem.
    let pinned = project_env_path_for(project_env, spec.ecosystem);
    if let Some(path) = pinned {
        return ToolchainMatch {
            ecosystem: spec.ecosystem,
            requested_version: spec.version.clone(),
            status: ToolchainMatchStatus::VersionMismatch,
            matched_version: None,
            matched_path: Some(path.to_string()),
            message: format!(
                "Project configures {} at {path}, but version could not be verified against CI {}.",
                spec.ecosystem.display_name(),
                spec.version
            ),
        };
    }

    ToolchainMatch {
        ecosystem: spec.ecosystem,
        requested_version: spec.version.clone(),
        status: ToolchainMatchStatus::Missing,
        matched_version: None,
        matched_path: None,
        message: format!(
            "No local {} SDK detected (CI requested {}).",
            spec.ecosystem.display_name(),
            spec.version
        ),
    }
}

fn project_env_path_for(env: &IdeProjectEnvironment, eco: IdeEcosystemKind) -> Option<&str> {
    match eco {
        IdeEcosystemKind::Java => env.java_home.as_deref(),
        IdeEcosystemKind::Kotlin => env.kotlin_home.as_deref(),
        IdeEcosystemKind::Go => env.go_root.as_deref(),
        IdeEcosystemKind::Rust => env.rust_toolchain.as_deref(),
        IdeEcosystemKind::Zig => env.zig_home.as_deref(),
        IdeEcosystemKind::Cpp => env.cpp_toolchain.as_deref(),
        IdeEcosystemKind::Dotnet => env.dotnet_root.as_deref(),
        IdeEcosystemKind::Node => env.node_home.as_deref(),
        IdeEcosystemKind::Python => env.python_interpreter.as_deref(),
        IdeEcosystemKind::Android => env.android_home.as_deref(),
        IdeEcosystemKind::Flutter => env.flutter_root.as_deref(),
        IdeEcosystemKind::Ios => env.xcode_developer_dir.as_deref(),
        IdeEcosystemKind::Shell | IdeEcosystemKind::Json => None,
    }
}

fn collect_service_requirements(
    fixture: &CiJobFixture,
    env_vars: &[CiEnvVarInput],
) -> Vec<CiServiceRequirement> {
    let mut out = fixture.services.clone();
    let mut seen: BTreeSet<String> = out.iter().map(|s| s.name.to_ascii_lowercase()).collect();

    for env in env_vars {
        let Some(val) = env.value.as_deref().map(str::trim) else {
            continue;
        };
        if let Some((svc_name, host, port)) = infer_service_from_env(&env.key, val) {
            if seen.insert(svc_name.to_ascii_lowercase()) {
                out.push(CiServiceRequirement {
                    name: svc_name,
                    image: None,
                    host: Some(host),
                    port,
                    env_key: Some(env.key.clone()),
                });
            }
        }
    }
    out
}

fn infer_service_from_env(key: &str, val: &str) -> Option<(String, String, Option<u16>)> {
    let (scheme, rest) = val.split_once("://")?;
    let scheme_lower = scheme.to_ascii_lowercase();
    let (default_name, default_port) = match scheme_lower.as_str() {
        "postgres" | "postgresql" => ("postgres", Some(5432)),
        "mysql" | "mariadb" => ("mysql", Some(3306)),
        "redis" | "rediss" => ("redis", Some(6379)),
        "mongodb" | "mongodb+srv" => ("mongodb", Some(27017)),
        "amqp" | "amqps" => ("rabbitmq", Some(5672)),
        "clickhouse" => ("clickhouse", Some(8123)),
        _ => return None,
    };
    let authority = rest.split('/').next().unwrap_or("");
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
    let (host, port) = match host_port.rsplit_once(':') {
        Some((h, p)) if !h.is_empty() => (h.to_string(), p.parse::<u16>().ok().or(default_port)),
        _ => (host_port.to_string(), default_port),
    };
    if host.is_empty() || looks_like_redacted_placeholder(&host) {
        return None;
    }
    let _ = key;
    Some((default_name.to_string(), host, port))
}

fn check_service_availability(
    req: &CiServiceRequirement,
    available: &[LocalServiceEndpoint],
) -> ServiceCheck {
    let req_lower = req.name.to_ascii_lowercase();
    let matched = available.iter().find(|s| {
        s.name.eq_ignore_ascii_case(&req.name)
            || s.name.to_ascii_lowercase().contains(&req_lower)
            || req.image.as_deref().is_some_and(|img| {
                img.to_ascii_lowercase()
                    .contains(&s.name.to_ascii_lowercase())
            })
    });

    match matched {
        Some(local) if local.reachable => {
            if let (Some(exp_p), Some(loc_p)) = (req.port, local.port) {
                if exp_p != loc_p {
                    return ServiceCheck {
                        name: req.name.clone(),
                        expected_host: req.host.clone(),
                        expected_port: req.port,
                        local_host: Some(local.host.clone()),
                        local_port: local.port,
                        status: ServiceAvailabilityStatus::PortMismatch,
                        message: format!(
                            "Service '{}' is running locally on {}:{} instead of CI port {exp_p}; update host/port mapping before running.",
                            req.name, local.host, loc_p
                        ),
                    };
                }
            }
            ServiceCheck {
                name: req.name.clone(),
                expected_host: req.host.clone(),
                expected_port: req.port,
                local_host: Some(local.host.clone()),
                local_port: local.port,
                status: ServiceAvailabilityStatus::Available,
                message: format!(
                    "Local service '{}' reachable at {}{}.",
                    req.name,
                    local.host,
                    local.port.map(|p| format!(":{p}")).unwrap_or_default()
                ),
            }
        }
        Some(local) => ServiceCheck {
            name: req.name.clone(),
            expected_host: req.host.clone(),
            expected_port: req.port,
            local_host: Some(local.host.clone()),
            local_port: local.port,
            status: ServiceAvailabilityStatus::Unavailable,
            message: format!(
                "Service '{}' is configured at {} but is currently unreachable.",
                req.name, local.host
            ),
        },
        None => ServiceCheck {
            name: req.name.clone(),
            expected_host: req.host.clone(),
            expected_port: req.port,
            local_host: None,
            local_port: None,
            status: ServiceAvailabilityStatus::Unavailable,
            message: format!(
                "CI service '{}'{} is not available locally; start a local container or enable a network bridge.",
                req.name,
                req.image
                    .as_deref()
                    .map(|i| format!(" ({i})"))
                    .unwrap_or_default()
            ),
        },
    }
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_sdk(eco: IdeEcosystemKind, version: &str, home: &str) -> IdeDetectedSdk {
        IdeDetectedSdk {
            ecosystem: eco,
            name: eco.display_name().into(),
            subtitle: version.into(),
            version: version.into(),
            arch: "aarch64".into(),
            home_path: home.into(),
            bin_path: format!("{home}/bin"),
            path: format!("{home}/bin"),
            source: "system".into(),
            valid: true,
        }
    }

    #[test]
    fn maps_failing_ci_fixture_command_revision_sdk_services_and_independent_secrets() {
        let fixture_json = r#"{
            "provider": "git_hub_actions",
            "job_name": "api-integration-tests",
            "run_id": "998877",
            "url": "https://github.com/acme/app/actions/runs/998877",
            "command": "RUST_LOG=debug cargo test -p api-service -- --nocapture",
            "working_dir": "/github/workspace/services/api",
            "revision": "abcdef1234567890abcdef1234567890abcdef12",
            "toolchains": [
                { "ecosystem": "rust", "version": "1.82" }
            ],
            "env_vars": [
                { "key": "APP_ENV", "value": "ci" },
                { "key": "STRIPE_API_KEY", "value": "***", "redacted": true, "secret": true, "source_hint": "GitHub Secret" },
                { "key": "DATABASE_URL", "value": "postgres://ciuser:superpass@postgres:5432/app_test" },
                { "key": "FEATURE_FLAG_MODE", "value": null },
                { "key": "LD_PRELOAD", "value": "/tmp/evil.so" },
                { "key": "GITHUB_SHA", "value": "abcdef123456" }
            ],
            "services": [
                { "name": "postgres", "image": "postgres:16", "host": "postgres", "port": 5432 },
                { "name": "redis", "image": "redis:7", "host": "redis", "port": 6379 }
            ]
        }"#;

        let fixture = parse_ci_job_fixture_json(fixture_json).expect("valid fixture");
        let ctx = LocalReproContext {
            workspace_root: PathBuf::from("/Users/dev/acme"),
            current_revision: Some("abcdef1234567890abcdef1234567890abcdef12".into()),
            dirty_worktree: false,
            project_env: IdeProjectEnvironment::default(),
            detected_sdks: vec![sample_sdk(
                IdeEcosystemKind::Rust,
                "1.82.0",
                "/Users/dev/.rustup/toolchains/1.82.0",
            )],
            available_local_secrets: BTreeSet::from(["STRIPE_API_KEY".to_string()]),
            available_services: vec![LocalServiceEndpoint {
                name: "postgres".into(),
                host: "127.0.0.1".into(),
                port: Some(5432),
                reachable: true,
            }],
        };

        let plan = map_ci_job_to_local_repro(&fixture, &ctx).expect("plan");

        // Command & working directory mapped cleanly.
        assert_eq!(plan.run_config.runner, IdeRunnerKind::CargoTest);
        assert_eq!(plan.run_config.command.as_deref(), Some("cargo"));
        assert_eq!(
            plan.run_config.args,
            vec!["test", "-p", "api-service", "--", "--nocapture"]
        );
        assert_eq!(
            plan.run_config.cwd.as_deref(),
            Some("/Users/dev/acme/services/api")
        );

        // Revision and SDK matched.
        assert_eq!(
            plan.revision_status,
            RevisionMatchStatus::Matched {
                revision: "abcdef1234567890abcdef1234567890abcdef12".into()
            }
        );
        assert_eq!(plan.toolchain_matches.len(), 1);
        assert_eq!(
            plan.toolchain_matches[0].status,
            ToolchainMatchStatus::Exact
        );
        assert_eq!(
            plan.run_config.sdk_path.as_deref(),
            Some("/Users/dev/.rustup/toolchains/1.82.0")
        );

        // Safe env vars mapped (including inline RUST_LOG=debug); dangerous & secrets excluded.
        assert_eq!(
            plan.run_config
                .env_overrides
                .get("APP_ENV")
                .map(String::as_str),
            Some("ci")
        );
        assert_eq!(
            plan.run_config
                .env_overrides
                .get("RUST_LOG")
                .map(String::as_str),
            Some("debug")
        );
        assert!(!plan.run_config.env_overrides.contains_key("STRIPE_API_KEY"));
        assert!(!plan.run_config.env_overrides.contains_key("DATABASE_URL"));
        assert!(!plan.run_config.env_overrides.contains_key("LD_PRELOAD"));
        assert!(!plan.run_config.env_overrides.contains_key("GITHUB_SHA"));

        // Secrets requested independently with accurate Keychain status.
        assert_eq!(plan.secret_bindings.len(), 2);
        let stripe = plan
            .secret_bindings
            .iter()
            .find(|s| s.key == "STRIPE_API_KEY")
            .expect("stripe secret request");
        assert!(stripe.already_in_keychain);
        assert_eq!(stripe.mode, SecretBindingMode::ConfirmExistingKeychain);
        let db = plan
            .secret_bindings
            .iter()
            .find(|s| s.key == "DATABASE_URL")
            .expect("db url secret request");
        assert!(!db.already_in_keychain);
        assert_eq!(db.mode, SecretBindingMode::RequestNewBinding);

        // Unavailable service flagged (redis missing, postgres available).
        let pg = plan
            .service_checks
            .iter()
            .find(|s| s.name == "postgres")
            .unwrap();
        assert_eq!(pg.status, ServiceAvailabilityStatus::Available);
        let redis = plan
            .service_checks
            .iter()
            .find(|s| s.name == "redis")
            .unwrap();
        assert_eq!(redis.status, ServiceAvailabilityStatus::Unavailable);

        // Not ready to run until secrets, missing env var, and unavailable service are reviewed.
        assert!(!plan.ready_to_run);
        assert!(plan
            .blocking_issues
            .iter()
            .any(|b| b.kind == CiReproBlockerKind::UnavailableService && b.subject == "redis"));
        assert!(plan
            .blocking_issues
            .iter()
            .any(|b| b.kind == CiReproBlockerKind::MissingEnvValue
                && b.subject == "FEATURE_FLAG_MODE"));
    }

    #[test]
    fn review_gate_rejects_unreviewed_secrets_and_never_persists_secret_values() {
        let fixture = CiJobFixture {
            provider: CiProvider::Jenkins,
            job_name: "go-unit".into(),
            run_id: Some("42".into()),
            url: None,
            command: "go test -run TestBilling ./...".into(),
            args: Vec::new(),
            working_dir: None,
            revision: Some("11111111".into()),
            branch: Some("main".into()),
            toolchains: vec![CiToolchainSpec {
                ecosystem: IdeEcosystemKind::Go,
                version: "1.23".into(),
                raw_hint: None,
            }],
            env_vars: vec![
                CiEnvVarInput {
                    key: "BILLING_TOKEN".into(),
                    value: Some("${{ secrets.BILLING_TOKEN }}".into()),
                    redacted: true,
                    secret: true,
                    source_hint: None,
                },
                CiEnvVarInput {
                    key: "REGION".into(),
                    value: None,
                    redacted: false,
                    secret: false,
                    source_hint: None,
                },
            ],
            services: Vec::new(),
        };

        let ctx = LocalReproContext {
            workspace_root: PathBuf::from("/repo"),
            current_revision: Some("22222222".into()),
            dirty_worktree: false,
            project_env: IdeProjectEnvironment::default(),
            detected_sdks: vec![sample_sdk(IdeEcosystemKind::Go, "1.22.5", "/usr/local/go")],
            available_local_secrets: BTreeSet::new(),
            available_services: Vec::new(),
        };

        let plan = map_ci_job_to_local_repro(&fixture, &ctx).expect("plan");
        assert_eq!(plan.run_config.runner, IdeRunnerKind::GoTest);
        assert_eq!(plan.run_config.test_filter.as_deref(), Some("TestBilling"));
        assert_eq!(
            plan.toolchain_matches[0].status,
            ToolchainMatchStatus::VersionMismatch
        );
        assert!(matches!(
            plan.revision_status,
            RevisionMatchStatus::Mismatch { .. }
        ));

        // Empty review must fail cleanly — never silently inventing credentials or ignoring mismatches.
        let err = apply_reviewed_bindings(&plan, &CiReproReviewDecision::default())
            .expect_err("unreviewed plan must be rejected");
        let msg = err.to_string();
        assert!(msg.contains("BILLING_TOKEN"));
        assert!(msg.contains("REGION"));

        // Redacted placeholder submitted as runtime secret must also be rejected.
        let mut bad_review = CiReproReviewDecision::default();
        bad_review.secret_resolutions.insert(
            "BILLING_TOKEN".into(),
            SecretBindingResolution::ProvideRuntimeOnly {
                value: "***".into(),
            },
        );
        bad_review
            .supplied_env_values
            .insert("REGION".into(), "us-east-1".into());
        bad_review
            .acknowledged_blockers
            .insert(CiReproBlockerKind::RevisionMismatch);
        bad_review
            .acknowledged_blockers
            .insert(CiReproBlockerKind::ToolchainMismatch);
        assert!(apply_reviewed_bindings(&plan, &bad_review).is_err());

        // Complete explicit human review succeeds and keeps secret out of persisted run_config.
        let mut good_review = bad_review;
        good_review.secret_resolutions.insert(
            "BILLING_TOKEN".into(),
            SecretBindingResolution::ProvideRuntimeOnly {
                value: "live-local-dev-token".into(),
            },
        );
        let launch = apply_reviewed_bindings(&plan, &good_review).expect("reviewed launch");
        assert_eq!(
            launch
                .run_config
                .env_overrides
                .get("REGION")
                .map(String::as_str),
            Some("us-east-1")
        );
        assert!(
            !launch
                .run_config
                .env_overrides
                .contains_key("BILLING_TOKEN"),
            "secret must never leak into persisted IdeRunConfig.env_overrides"
        );
        assert_eq!(
            launch
                .runtime_only_secrets
                .get("BILLING_TOKEN")
                .map(String::as_str),
            Some("live-local-dev-token")
        );
    }

    #[test]
    fn blocks_parent_traversal_working_directory_even_if_acknowledged() {
        let fixture = CiJobFixture {
            provider: CiProvider::Generic,
            job_name: "escape".into(),
            run_id: None,
            url: None,
            command: "pytest -k smoke".into(),
            args: Vec::new(),
            working_dir: Some("../../etc".into()),
            revision: None,
            branch: None,
            toolchains: Vec::new(),
            env_vars: Vec::new(),
            services: Vec::new(),
        };
        let ctx = LocalReproContext {
            workspace_root: PathBuf::from("/Users/dev/project"),
            ..LocalReproContext::default()
        };
        let plan = map_ci_job_to_local_repro(&fixture, &ctx).expect("plan");
        assert!(plan
            .blocking_issues
            .iter()
            .any(|b| b.kind == CiReproBlockerKind::UnsafeWorkingDir));

        let mut review = CiReproReviewDecision::default();
        review
            .acknowledged_blockers
            .insert(CiReproBlockerKind::UnsafeWorkingDir);
        assert!(
            apply_reviewed_bindings(&plan, &review).is_err(),
            "path traversal blocker must not be bypassable"
        );
    }

    #[test]
    fn detects_real_git_revision_from_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let mut init = otto_git_cmd::hardened_std_command();
        otto_git_cmd::test_hermetic(&mut init);
        #[allow(clippy::disallowed_methods)]
        let ok = init
            .args(["init"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(ok.status.success());

        std::fs::write(dir.path().join("README.md"), "hello\n").unwrap();
        for args in [
            vec!["config", "user.email", "ci@example.com"],
            vec!["config", "user.name", "CI Bot"],
            vec!["add", "README.md"],
            vec!["commit", "-m", "initial"],
        ] {
            let mut cmd = otto_git_cmd::hardened_std_command();
            otto_git_cmd::test_hermetic(&mut cmd);
            #[allow(clippy::disallowed_methods)]
            let out = cmd.args(&args).current_dir(dir.path()).output().unwrap();
            assert!(out.status.success(), "git {:?} failed", args);
        }

        let ctx = LocalReproContext::from_local_workspace(
            dir.path(),
            IdeProjectEnvironment::default(),
            Vec::new(),
            Vec::new(),
        );
        let head = ctx.current_revision.clone().expect("detected HEAD SHA");
        assert_eq!(head.len(), 40);
        assert!(!ctx.dirty_worktree);

        let fixture = CiJobFixture {
            provider: CiProvider::GitLab,
            job_name: "smoke".into(),
            run_id: None,
            url: None,
            command: "echo ok".into(),
            args: Vec::new(),
            working_dir: Some("/builds/acme/repo".into()),
            revision: Some(head[..10].to_string()),
            branch: None,
            toolchains: Vec::new(),
            env_vars: Vec::new(),
            services: Vec::new(),
        };
        let plan = map_ci_job_to_local_repro(&fixture, &ctx).expect("plan");
        assert_eq!(
            plan.revision_status,
            RevisionMatchStatus::Matched { revision: head }
        );
        assert!(plan.ready_to_run);
    }

    #[tokio::test]
    async fn ot_17_01_routed_ci_repro_plan_review_and_save_preserves_separate_bindings() {
        use axum::body::Body;
        use axum::http::{Request, StatusCode};
        use otto_core::auth::{AuthUser, BoxFuture, RoleChecker};
        use otto_core::domain::{User, WorkspaceRole};
        use otto_core::secrets::SecretStore;
        use otto_core::Id;
        use std::path::PathBuf;
        use std::sync::Arc;
        use tower::ServiceExt;

        struct NoopSecrets;
        impl SecretStore for NoopSecrets {
            fn put(&self, _k: &str, _v: &str) -> Result<()> {
                Ok(())
            }
            fn get(&self, _k: &str) -> Result<Option<String>> {
                Ok(None)
            }
            fn delete(&self, _k: &str) -> Result<()> {
                Ok(())
            }
        }
        struct AllowRoles;
        impl RoleChecker for AllowRoles {
            fn check<'a>(
                &'a self,
                _user: &'a User,
                _workspace_id: &'a Id,
                _min: WorkspaceRole,
            ) -> BoxFuture<'a, Result<()>> {
                Box::pin(async { Ok(()) })
            }
        }
        #[derive(Clone)]
        struct TestCiCtx {
            ide: Arc<crate::IdeEngine>,
            pool: DbPool,
            secrets: Arc<dyn SecretStore>,
            roles: Arc<dyn RoleChecker>,
            data_dir: PathBuf,
        }
        impl crate::IdeCtx for TestCiCtx {
            fn ide(&self) -> &Arc<crate::IdeEngine> {
                &self.ide
            }
            fn pool(&self) -> DbPool {
                self.pool.clone()
            }
            fn secrets(&self) -> &Arc<dyn SecretStore> {
                &self.secrets
            }
            fn data_dir(&self) -> &Path {
                &self.data_dir
            }
            fn roles(&self) -> &Arc<dyn RoleChecker> {
                &self.roles
            }
            fn resolve_ssh_connection<'a>(
                &'a self,
                _user: &'a User,
                _connection_id: &'a Id,
            ) -> BoxFuture<'a, Result<crate::IdeSshSpec>> {
                Box::pin(async { Err(Error::Invalid("unused".into())) })
            }
            fn authorize_local_target<'a>(
                &'a self,
                _user: &'a User,
                _spec: &'a IdeTargetSpec,
                _write: bool,
            ) -> BoxFuture<'a, Result<()>> {
                Box::pin(async { Ok(()) })
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("repo");
        std::fs::create_dir_all(&ws).unwrap();
        let db_path = tmp.path().join("ci.sqlite");
        let pool = otto_state::open(&db_path).await.unwrap();
        let data_dir = tmp.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();
        let ctx = TestCiCtx {
            ide: Arc::new(crate::IdeEngine::new(data_dir.clone())),
            pool: pool.clone(),
            secrets: Arc::new(NoopSecrets),
            roles: Arc::new(AllowRoles),
            data_dir,
        };
        let app = crate::http::api_router(Arc::new(ctx.clone()));
        let root_user = AuthUser(User {
            id: "root-ci".into(),
            username: "root".into(),
            display_name: "Root".into(),
            is_root: true,
            disabled: false,
            created_at: chrono::Utc::now(),
        });

        let fixture = CiJobFixture {
            provider: CiProvider::GitHubActions,
            job_name: "api-integration-tests".into(),
            run_id: Some("run-901".into()),
            url: None,
            command: "cargo test --test integration -- --nocapture".into(),
            args: Vec::new(),
            working_dir: Some("/home/runner/work/repo/repo".into()),
            revision: Some("abcdef123456".into()),
            branch: Some("main".into()),
            toolchains: vec![CiToolchainSpec {
                ecosystem: crate::types::IdeEcosystemKind::Rust,
                version: "1.85.0".into(),
                raw_hint: Some("dtolnay/rust-toolchain@1.85.0".into()),
            }],
            env_vars: vec![
                CiEnvVarInput {
                    key: "RUST_LOG".into(),
                    value: Some("info".into()),
                    redacted: false,
                    secret: false,
                    source_hint: None,
                },
                CiEnvVarInput {
                    key: "STRIPE_SECRET_KEY".into(),
                    value: None,
                    redacted: true,
                    secret: true,
                    source_hint: Some("GitHub secret".into()),
                },
                CiEnvVarInput {
                    key: "JWT_SIGNING_SECRET".into(),
                    value: None,
                    redacted: true,
                    secret: true,
                    source_hint: Some("GitHub secret".into()),
                },
            ],
            services: vec![
                CiServiceRequirement {
                    name: "postgres".into(),
                    image: Some("postgres:16".into()),
                    host: Some("localhost".into()),
                    port: Some(5432),
                    env_key: Some("DATABASE_URL".into()),
                },
                CiServiceRequirement {
                    name: "redis".into(),
                    image: Some("redis:7".into()),
                    host: Some("localhost".into()),
                    port: Some(6379),
                    env_key: Some("REDIS_URL".into()),
                },
            ],
        };

        // 1. Plan via HTTP with Postgres available and Redis missing.
        let plan_body = serde_json::json!({
            "target": { "kind": "local", "root": ws.to_string_lossy() },
            "fixture": fixture,
            "available_services": [
                { "name": "postgres", "host": "127.0.0.1", "port": 5432, "reachable": true }
            ]
        });
        let plan_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/ide/environments/ci-repro/plan")
                    .header("content-type", "application/json")
                    .extension(root_user.clone())
                    .body(Body::from(plan_body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(plan_resp.status(), StatusCode::OK);
        let plan_bytes = axum::body::to_bytes(plan_resp.into_body(), 262_144)
            .await
            .unwrap();
        let plan: CiReproPlan = serde_json::from_slice(&plan_bytes).unwrap();
        assert!(!plan.ready_to_run);
        assert!(plan
            .service_checks
            .iter()
            .any(|s| s.name == "redis" && s.status == ServiceAvailabilityStatus::Unavailable));
        assert_eq!(
            plan.secret_bindings.len(),
            2,
            "both independent secrets must produce independent prompts"
        );

        // 2. Review & save via HTTP with separate secret bindings (one keychain, one runtime-only).
        let mut review = CiReproReviewDecision::default();
        review.secret_resolutions.insert(
            "STRIPE_SECRET_KEY".into(),
            SecretBindingResolution::BindKeychain {
                keychain_key: Some("local/stripe-sandbox".into()),
            },
        );
        review.secret_resolutions.insert(
            "JWT_SIGNING_SECRET".into(),
            SecretBindingResolution::ProvideRuntimeOnly {
                value: "ephemeral-jwt-val".into(),
            },
        );
        review.override_sdk_path = Some("/usr/local/rust-1.85".into());
        review
            .acknowledged_blockers
            .insert(CiReproBlockerKind::UnavailableService);
        review
            .acknowledged_blockers
            .insert(CiReproBlockerKind::RevisionMismatch);

        let save_body = serde_json::json!({
            "target": { "kind": "local", "root": ws.to_string_lossy() },
            "plan": plan,
            "review": review,
            "launch": false
        });
        let save_resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/ide/environments/ci-repro/save")
                    .header("content-type", "application/json")
                    .extension(root_user)
                    .body(Body::from(save_body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let save_status = save_resp.status();
        let save_bytes = axum::body::to_bytes(save_resp.into_body(), 262_144)
            .await
            .unwrap();
        assert_eq!(
            save_status,
            StatusCode::OK,
            "save failed: {}",
            String::from_utf8_lossy(&save_bytes)
        );
        let saved: serde_json::Value = serde_json::from_slice(&save_bytes).unwrap();
        assert_eq!(saved["run_config"]["runner"], "cargo_test");
        assert_eq!(saved["run_config"]["sdk_path"], "/usr/local/rust-1.85");
        assert_eq!(
            saved["keychain_secret_bindings"],
            serde_json::json!(["STRIPE_SECRET_KEY"])
        );
        assert_eq!(
            saved["runtime_only_secret_keys"],
            serde_json::json!(["JWT_SIGNING_SECRET"])
        );
        // Persisted run_config must NEVER contain secret values.
        assert!(saved["run_config"]["env_overrides"]
            .get("JWT_SIGNING_SECRET")
            .is_none());
        assert!(saved["run_config"]["env_overrides"]
            .get("STRIPE_SECRET_KEY")
            .is_none());
        assert_eq!(saved["run_config"]["env_overrides"]["RUST_LOG"], "info");
    }

    #[test]
    fn ot17_01_cargo_nextest_preserves_exact_argv_through_runner_command() {
        let dir = tempfile::tempdir().unwrap();
        let fixture = CiJobFixture {
            provider: CiProvider::GitHubActions,
            job_name: "nextest-unit".into(),
            run_id: Some("gh-nextest-1".into()),
            url: None,
            revision: Some("abcdef123456".into()),
            branch: None,
            command: "cargo nextest run --workspace -E 'test(billing)'".into(),
            args: Vec::new(),
            working_dir: None,
            env_vars: Vec::new(),
            toolchains: Vec::new(),
            services: Vec::new(),
        };
        let ctx = LocalReproContext {
            workspace_root: dir.path().to_path_buf(),
            current_revision: Some("abcdef123456".into()),
            dirty_worktree: false,
            ..LocalReproContext::default()
        };

        let plan = map_ci_job_to_local_repro(&fixture, &ctx).unwrap();
        assert_eq!(plan.run_config.runner, IdeRunnerKind::Custom);
        assert_eq!(plan.run_config.command.as_deref(), Some("cargo"));
        assert_eq!(
            plan.run_config.args,
            vec!["nextest", "run", "--workspace", "-E", "test(billing)"]
        );
        assert_eq!(plan.run_config.test_filter, None);

        let resolved = apply_reviewed_bindings(&plan, &CiReproReviewDecision::default()).unwrap();
        let (prog, argv) = crate::environments::runner_cmd::build_runner_command(
            &resolved.run_config,
            crate::types::IdeTargetKind::Local,
            dir.path().to_str().unwrap(),
            &BTreeMap::new(),
        );
        assert_eq!(prog, "cargo");
        assert_eq!(
            argv,
            vec!["nextest", "run", "--workspace", "-E", "test(billing)"],
            "final launch command must preserve nextest argv and must never prepend `test`"
        );
    }
}
