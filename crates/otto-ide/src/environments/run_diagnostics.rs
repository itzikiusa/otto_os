//! Focused Run & Environment diagnostics for Otto IDE (Pass 5):
//! - OT-17.04: Show inherited environment overrides without displaying secret values
//! - OT-17.05: Compare two run configurations field by field
//! - OT-17.06: Detect a stale port assignment before a debug launch
//! - OT-17.07: Offer restart from a changed test with the same parameters
//! - OT-17.17: Provide per-test rerun commands from structured output
//! - OT-17.18: Report terminated children after stopping a compound run
//! - OT-17.19: Compare benchmark distributions across toolchain versions
//! - OT-17.24: Capture a failing scratch run as an isolated test fixture
//! - OT-17.25: Explain why a remote target cannot use a local runner
//! - Shared `RunSessionGuard`: identifies configuration per run and preserves the prior
//!   active session when a second configuration fails due to an unavailable toolchain.

use std::collections::{BTreeMap, BTreeSet};
use std::net::TcpListener;

use serde::{Deserialize, Serialize};

use super::db_store::{is_dangerous_loader_env_key, is_reserved_internal_env_key};
use crate::types::{
    IdeDebugLaunchSpec, IdeDetectedSdk, IdeProjectEnvironment, IdeRunConfig, IdeRunnerKind,
    IdeTargetKind, IdeTargetSpec, IdeTestCaseResult, IdeTestCaseStatus,
};

/// Canonical placeholder displayed whenever a secret value must never be shown.
pub const MASKED_SECRET_DISPLAY: &str = "•••••••• (secret)";

// ---------------------------------------------------------------------------
// Shared Configuration Identity & Prior-Session Preservation Guard
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveRunSessionRef {
    pub session_id: String,
    pub config_id: String,
    pub config_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toolchain_id: Option<String>,
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ConfigLaunchDecision {
    Accepted {
        session: ActiveRunSessionRef,
    },
    RejectedPreservingPrior {
        failed_config_id: String,
        failed_config_name: String,
        missing_toolchain: String,
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        preserved_session: Option<ActiveRunSessionRef>,
    },
}

/// Guards session transitions across project configurations so that launching a
/// configuration with an unavailable toolchain identifies the failing configuration
/// and preserves the prior active session untouched.
#[derive(Debug, Clone, Default)]
pub struct RunSessionGuard {
    active: Option<ActiveRunSessionRef>,
}

impl RunSessionGuard {
    pub fn new(initial: Option<ActiveRunSessionRef>) -> Self {
        Self { active: initial }
    }

    pub fn active(&self) -> Option<&ActiveRunSessionRef> {
        self.active.as_ref()
    }

    pub fn try_launch_config(
        &mut self,
        config: &IdeRunConfig,
        available_sdks: &[IdeDetectedSdk],
        next_session_id: impl Into<String>,
    ) -> ConfigLaunchDecision {
        let config_id = if config.id.trim().is_empty() {
            config.name.clone()
        } else {
            config.id.clone()
        };
        if let Some(missing) = find_unavailable_toolchain(config, available_sdks) {
            return ConfigLaunchDecision::RejectedPreservingPrior {
                failed_config_id: config_id,
                failed_config_name: config.name.clone(),
                missing_toolchain: missing.clone(),
                reason: format!(
                    "Configuration '{}' requires unavailable toolchain '{}'; prior session preserved.",
                    config.name, missing
                ),
                preserved_session: self.active.clone(),
            };
        }
        let session = ActiveRunSessionRef {
            session_id: next_session_id.into(),
            config_id,
            config_name: config.name.clone(),
            toolchain_id: config.toolchain_id.clone(),
            state: "running".to_string(),
        };
        self.active = Some(session.clone());
        ConfigLaunchDecision::Accepted { session }
    }
}

/// Return the missing toolchain descriptor if `config` requests a toolchain/SDK
/// that is not available among `available_sdks`.
pub fn find_unavailable_toolchain(
    config: &IdeRunConfig,
    available_sdks: &[IdeDetectedSdk],
) -> Option<String> {
    if let Some(tc_id) = config
        .toolchain_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let matched = available_sdks.iter().any(|sdk| {
            if !sdk.valid {
                return false;
            }
            let eco = sdk.ecosystem.as_str();
            let exact = format!("{eco}:{}", sdk.version);
            tc_id.eq_ignore_ascii_case(&exact)
                || tc_id.eq_ignore_ascii_case(&sdk.version)
                || tc_id.eq_ignore_ascii_case(&sdk.name)
                || (tc_id.starts_with(&format!("{eco}:"))
                    && sdk
                        .version
                        .starts_with(tc_id.trim_start_matches(&format!("{eco}:"))))
        });
        if !matched {
            return Some(tc_id.to_string());
        }
    }
    if let Some(sdk_path) = config
        .sdk_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let matched = available_sdks.iter().any(|sdk| {
            sdk.valid
                && (sdk.path == sdk_path || sdk.home_path == sdk_path || sdk.bin_path == sdk_path)
        });
        if !matched {
            return Some(sdk_path.to_string());
        }
    }
    None
}

// ---------------------------------------------------------------------------
// OT-17.04: Show inherited environment overrides without displaying secret values
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvLayerSource {
    Shell,
    Dotenv,
    ProjectEnv,
    RunConfig,
    LaunchOverride,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InheritedEnvOverrideRow {
    pub key: String,
    pub effective_layer: EnvLayerSource,
    /// Earlier layers whose value for `key` was shadowed by `effective_layer`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overridden_layers: Vec<EnvLayerSource>,
    pub is_secret: bool,
    /// Human-safe display string. Never contains raw secret text.
    pub display_value: String,
    /// Always `None` when `is_secret == true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_preview: Option<String>,
    pub blocked_dangerous: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InheritedEnvPreview {
    pub config_id: String,
    pub config_name: String,
    pub inherit_shell_env: bool,
    pub total_keys: usize,
    pub overridden_count: usize,
    pub secret_count: usize,
    pub rows: Vec<InheritedEnvOverrideRow>,
}

/// Resolve the layered environment view for a run configuration, surfacing which
/// layer supplied each key and which inherited layers were overridden while NEVER
/// emitting secret values into `display_value` or `value_preview`.
pub fn resolve_inherited_env_overrides(
    config: &IdeRunConfig,
    project_env: &IdeProjectEnvironment,
    shell_env: &BTreeMap<String, String>,
    dotenv_vars: &BTreeMap<String, String>,
    launch_overrides: &BTreeMap<String, String>,
) -> InheritedEnvPreview {
    let mut secret_keys: BTreeSet<String> = BTreeSet::new();
    for entry in &project_env.env_vars {
        if entry.secret || looks_like_secret_key(&entry.key) {
            secret_keys.insert(entry.key.clone());
        }
    }

    let mut history: BTreeMap<String, Vec<(EnvLayerSource, Option<String>, bool)>> =
        BTreeMap::new();

    if config.inherit_shell_env {
        for (k, v) in shell_env {
            let is_sec =
                secret_keys.contains(k) || looks_like_secret_key(k) || has_embedded_creds(v);
            history.entry(k.clone()).or_default().push((
                EnvLayerSource::Shell,
                Some(v.clone()),
                is_sec,
            ));
        }
    }

    for (k, v) in dotenv_vars {
        let is_sec = secret_keys.contains(k) || looks_like_secret_key(k) || has_embedded_creds(v);
        history.entry(k.clone()).or_default().push((
            EnvLayerSource::Dotenv,
            Some(v.clone()),
            is_sec,
        ));
    }

    for entry in &project_env.env_vars {
        let is_sec = entry.secret
            || secret_keys.contains(&entry.key)
            || looks_like_secret_key(&entry.key)
            || entry.value.as_deref().is_some_and(has_embedded_creds);
        let val = if is_sec { None } else { entry.value.clone() };
        history.entry(entry.key.clone()).or_default().push((
            EnvLayerSource::ProjectEnv,
            val,
            is_sec,
        ));
    }

    for (k, v) in &config.env_overrides {
        let is_sec = secret_keys.contains(k) || looks_like_secret_key(k) || has_embedded_creds(v);
        history.entry(k.clone()).or_default().push((
            EnvLayerSource::RunConfig,
            Some(v.clone()),
            is_sec,
        ));
    }

    for (k, v) in launch_overrides {
        let is_sec = secret_keys.contains(k) || looks_like_secret_key(k) || has_embedded_creds(v);
        history.entry(k.clone()).or_default().push((
            EnvLayerSource::LaunchOverride,
            Some(v.clone()),
            is_sec,
        ));
    }

    let mut rows = Vec::with_capacity(history.len());
    let mut overridden_count = 0usize;
    let mut secret_count = 0usize;

    for (key, entries) in history {
        let is_secret = entries.iter().any(|(_, _, s)| *s) || secret_keys.contains(&key);
        let blocked_dangerous =
            is_dangerous_loader_env_key(&key) || is_reserved_internal_env_key(&key);
        let Some((effective_layer, last_val, _)) = entries.last() else {
            continue;
        };
        let overridden_layers: Vec<EnvLayerSource> = entries
            .iter()
            .take(entries.len().saturating_sub(1))
            .map(|(layer, _, _)| *layer)
            .collect();
        if !overridden_layers.is_empty() {
            overridden_count += 1;
        }
        if is_secret {
            secret_count += 1;
        }
        let (display_value, value_preview) = if is_secret {
            (MASKED_SECRET_DISPLAY.to_string(), None)
        } else {
            let val = last_val.clone().unwrap_or_default();
            (val.clone(), Some(val))
        };
        rows.push(InheritedEnvOverrideRow {
            key,
            effective_layer: *effective_layer,
            overridden_layers,
            is_secret,
            display_value,
            value_preview,
            blocked_dangerous,
        });
    }

    let total_keys = rows.len();
    InheritedEnvPreview {
        config_id: config.id.clone(),
        config_name: config.name.clone(),
        inherit_shell_env: config.inherit_shell_env,
        total_keys,
        overridden_count,
        secret_count,
        rows,
    }
}

// ---------------------------------------------------------------------------
// OT-17.05: Compare two run configurations field by field
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunConfigFieldDiff {
    pub field: String,
    pub left_value: String,
    pub right_value: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvKeyDiffKind {
    AddedInRight,
    RemovedFromRight,
    Changed,
    Unchanged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunConfigEnvKeyDiff {
    pub key: String,
    pub kind: EnvKeyDiffKind,
    pub is_secret: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_display: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub right_display: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunConfigComparison {
    pub left_id: String,
    pub left_name: String,
    pub right_id: String,
    pub right_name: String,
    pub identical: bool,
    pub changed_fields: Vec<RunConfigFieldDiff>,
    pub unchanged_fields: Vec<String>,
    pub env_diffs: Vec<RunConfigEnvKeyDiff>,
}

/// Compare two [`IdeRunConfig`] records field by field, masking any secret env keys.
pub fn compare_run_configs(
    left: &IdeRunConfig,
    right: &IdeRunConfig,
    known_secret_keys: &BTreeSet<String>,
) -> RunConfigComparison {
    let mut changed_fields = Vec::new();
    let mut unchanged_fields = Vec::new();

    let format_list = |items: &[String]| -> String {
        if items.is_empty() {
            String::new()
        } else {
            serde_json::to_string(items).unwrap_or_else(|_| items.join(" "))
        }
    };

    let scalar_fields: [(&str, String, String); 14] = [
        ("name", left.name.clone(), right.name.clone()),
        (
            "runner",
            format!("{:?}", left.runner),
            format!("{:?}", right.runner),
        ),
        (
            "command",
            left.command.clone().unwrap_or_default(),
            right.command.clone().unwrap_or_default(),
        ),
        (
            "cwd",
            left.cwd.clone().unwrap_or_default(),
            right.cwd.clone().unwrap_or_default(),
        ),
        (
            "env_file",
            left.env_file.clone().unwrap_or_default(),
            right.env_file.clone().unwrap_or_default(),
        ),
        (
            "inherit_shell_env",
            left.inherit_shell_env.to_string(),
            right.inherit_shell_env.to_string(),
        ),
        (
            "sdk_path",
            left.sdk_path.clone().unwrap_or_default(),
            right.sdk_path.clone().unwrap_or_default(),
        ),
        (
            "toolchain_id",
            left.toolchain_id.clone().unwrap_or_default(),
            right.toolchain_id.clone().unwrap_or_default(),
        ),
        (
            "before_launch",
            left.before_launch.clone().unwrap_or_default(),
            right.before_launch.clone().unwrap_or_default(),
        ),
        (
            "target_path",
            left.target_path.clone().unwrap_or_default(),
            right.target_path.clone().unwrap_or_default(),
        ),
        (
            "test_filter",
            left.test_filter.clone().unwrap_or_default(),
            right.test_filter.clone().unwrap_or_default(),
        ),
        (
            "skip_tests",
            left.skip_tests.to_string(),
            right.skip_tests.to_string(),
        ),
        (
            "offline",
            left.offline.to_string(),
            right.offline.to_string(),
        ),
        (
            "coverage",
            left.coverage.to_string(),
            right.coverage.to_string(),
        ),
    ];
    for (field, l, r) in scalar_fields {
        if l == r {
            unchanged_fields.push(field.to_string());
        } else {
            changed_fields.push(RunConfigFieldDiff {
                field: field.to_string(),
                left_value: l,
                right_value: r,
            });
        }
    }

    let list_fields: [(&str, &[String], &[String]); 5] = [
        ("args", &left.args, &right.args),
        ("build_flags", &left.build_flags, &right.build_flags),
        (
            "compound_configs",
            &left.compound_configs,
            &right.compound_configs,
        ),
        (
            "maven_profiles",
            &left.maven_profiles,
            &right.maven_profiles,
        ),
        (
            "spring_profiles",
            &left.spring_profiles,
            &right.spring_profiles,
        ),
    ];
    for (field, l, r) in list_fields {
        if l == r {
            unchanged_fields.push(field.to_string());
        } else {
            changed_fields.push(RunConfigFieldDiff {
                field: field.to_string(),
                left_value: format_list(l),
                right_value: format_list(r),
            });
        }
    }

    let mut all_env_keys: BTreeSet<String> = BTreeSet::new();
    all_env_keys.extend(left.env_overrides.keys().cloned());
    all_env_keys.extend(right.env_overrides.keys().cloned());

    let mut env_diffs = Vec::with_capacity(all_env_keys.len());
    let mut env_has_diff = false;

    for key in all_env_keys {
        let lv = left.env_overrides.get(&key);
        let rv = right.env_overrides.get(&key);
        let is_secret = known_secret_keys.contains(&key)
            || looks_like_secret_key(&key)
            || lv.is_some_and(|v| has_embedded_creds(v))
            || rv.is_some_and(|v| has_embedded_creds(v));

        let kind = match (lv, rv) {
            (None, Some(_)) => EnvKeyDiffKind::AddedInRight,
            (Some(_), None) => EnvKeyDiffKind::RemovedFromRight,
            (Some(l), Some(r)) if l == r => EnvKeyDiffKind::Unchanged,
            (Some(_), Some(_)) => EnvKeyDiffKind::Changed,
            (None, None) => EnvKeyDiffKind::Unchanged,
        };
        if kind != EnvKeyDiffKind::Unchanged {
            env_has_diff = true;
        }
        let mask = |opt: Option<&String>| {
            opt.map(|v| {
                if is_secret {
                    MASKED_SECRET_DISPLAY.to_string()
                } else {
                    v.clone()
                }
            })
        };
        env_diffs.push(RunConfigEnvKeyDiff {
            key,
            kind,
            is_secret,
            left_display: mask(lv),
            right_display: mask(rv),
        });
    }

    let identical = changed_fields.is_empty() && !env_has_diff;
    RunConfigComparison {
        left_id: left.id.clone(),
        left_name: left.name.clone(),
        right_id: right.id.clone(),
        right_name: right.name.clone(),
        identical,
        changed_fields,
        unchanged_fields,
        env_diffs,
    }
}

// ---------------------------------------------------------------------------
// OT-17.06: Detect a stale port assignment before a debug launch
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortOccupantRecord {
    pub port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    pub process_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_id: Option<String>,
    pub from_prior_session: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StalePortStatus {
    Available,
    OccupiedByStaleSession,
    OccupiedByExternalProcess,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StalePortCheckResult {
    pub config_id: String,
    pub port: u16,
    pub status: StalePortStatus,
    pub blocks_launch: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occupant: Option<PortOccupantRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_free_port: Option<u16>,
    pub remediation: String,
}

/// Inspect whether the debug launch port is stale/occupied before spawning the adapter.
/// When `probe_loopback_socket` is `true`, also probes `127.0.0.1:<port>` bind availability.
pub fn detect_stale_port_assignment(
    config_id: &str,
    launch: &IdeDebugLaunchSpec,
    known_occupants: &[PortOccupantRecord],
    probe_loopback_socket: bool,
) -> Option<StalePortCheckResult> {
    let port = launch
        .attach_port
        .or_else(|| extract_port_from_args(&launch.args))?;

    let occupied_ports: BTreeSet<u16> = known_occupants.iter().map(|o| o.port).collect();
    let suggest_free = |start: u16| -> Option<u16> {
        (1..=32u16).find_map(|offset| {
            let cand = start.checked_add(offset)?;
            if occupied_ports.contains(&cand) {
                return None;
            }
            if probe_loopback_socket && TcpListener::bind(("127.0.0.1", cand)).is_err() {
                return None;
            }
            Some(cand)
        })
    };

    if let Some(occ) = known_occupants.iter().find(|o| o.port == port) {
        let status = if occ.from_prior_session {
            StalePortStatus::OccupiedByStaleSession
        } else {
            StalePortStatus::OccupiedByExternalProcess
        };
        let suggested = suggest_free(port);
        let remediation = if occ.from_prior_session {
            format!(
                "Port {port} is still held by stale debug process '{}' (PID {}). Stop it or switch to port {}.",
                occ.process_name,
                occ.pid
                    .map(|p| p.to_string())
                    .unwrap_or_else(|| "unknown".into()),
                suggested
                    .map(|p| p.to_string())
                    .unwrap_or_else(|| "an available port".into())
            )
        } else {
            format!(
                "Port {port} is in use by external process '{}'. Reassign the debug port to {}.",
                occ.process_name,
                suggested
                    .map(|p| p.to_string())
                    .unwrap_or_else(|| "an available port".into())
            )
        };
        return Some(StalePortCheckResult {
            config_id: config_id.to_string(),
            port,
            status,
            blocks_launch: true,
            occupant: Some(occ.clone()),
            suggested_free_port: suggested,
            remediation,
        });
    }

    if probe_loopback_socket && TcpListener::bind(("127.0.0.1", port)).is_err() {
        let suggested = suggest_free(port);
        return Some(StalePortCheckResult {
            config_id: config_id.to_string(),
            port,
            status: StalePortStatus::OccupiedByExternalProcess,
            blocks_launch: true,
            occupant: Some(PortOccupantRecord {
                port,
                pid: None,
                process_name: "local listener".into(),
                config_id: None,
                from_prior_session: false,
            }),
            suggested_free_port: suggested,
            remediation: format!(
                "Loopback port {port} is already bound; switch debug port to {}.",
                suggested
                    .map(|p| p.to_string())
                    .unwrap_or_else(|| "another free port".into())
            ),
        });
    }

    Some(StalePortCheckResult {
        config_id: config_id.to_string(),
        port,
        status: StalePortStatus::Available,
        blocks_launch: false,
        occupant: None,
        suggested_free_port: None,
        remediation: format!("Port {port} is available for debug launch."),
    })
}

fn extract_port_from_args(args: &[String]) -> Option<u16> {
    for (idx, arg) in args.iter().enumerate() {
        for prefix in ["--inspect=", "--inspect-brk=", "--port=", "-p="] {
            if let Some(rest) = arg.strip_prefix(prefix) {
                let port_str = rest.rsplit(':').next().unwrap_or(rest);
                if let Ok(p) = port_str.parse::<u16>() {
                    return Some(p);
                }
            }
        }
        if matches!(arg.as_str(), "--port" | "-p" | "--listen") {
            if let Some(next) = args.get(idx + 1) {
                let port_str = next.rsplit(':').next().unwrap_or(next);
                if let Ok(p) = port_str.parse::<u16>() {
                    return Some(p);
                }
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// OT-17.07: Offer restart from a changed test with the same parameters
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedTestRestartOffer {
    pub config_id: String,
    pub config_name: String,
    pub changed_files: Vec<String>,
    pub matched_test_names: Vec<String>,
    pub restart_config: IdeRunConfig,
    pub preserved_args: Vec<String>,
    pub preserved_env_keys: Vec<String>,
    pub summary: String,
}

/// When workspace test files are modified after a run, offer a targeted restart
/// of the affected tests while preserving the prior run's exact parameters
/// (args, build_flags, env_overrides, sdk_path, toolchain_id, cwd).
pub fn plan_changed_test_restart(
    previous_config: &IdeRunConfig,
    previous_results: &[IdeTestCaseResult],
    changed_files: &[String],
) -> Option<ChangedTestRestartOffer> {
    if changed_files.is_empty() {
        return None;
    }
    let normalized_changed: Vec<String> = changed_files
        .iter()
        .map(|p| normalize_rel_path(p))
        .filter(|p| !p.is_empty())
        .collect();
    if normalized_changed.is_empty() {
        return None;
    }

    let mut matched_tests = Vec::new();
    let mut matched_files = BTreeSet::new();

    for tc in previous_results {
        if let Some(file) = tc.file.as_deref() {
            let norm_tc = normalize_rel_path(file);
            if normalized_changed.iter().any(|c| {
                norm_tc == *c
                    || norm_tc.ends_with(&format!("/{c}"))
                    || c.ends_with(&format!("/{norm_tc}"))
            }) {
                if !matched_tests.contains(&tc.name) {
                    matched_tests.push(tc.name.clone());
                }
                matched_files.insert(norm_tc);
            }
        }
    }

    // Also match when the run config's own target_path was edited.
    if matched_tests.is_empty() {
        if let Some(target_path) = previous_config.target_path.as_deref() {
            let norm_tp = normalize_rel_path(target_path);
            if normalized_changed
                .iter()
                .any(|c| norm_tp == *c || norm_tp.ends_with(&format!("/{c}")))
            {
                matched_files.insert(norm_tp);
                if let Some(tf) = previous_config.test_filter.clone() {
                    matched_tests.push(tf);
                }
            }
        }
    }

    if matched_files.is_empty() {
        return None;
    }

    let mut restart_config = previous_config.clone();
    if !matched_tests.is_empty() {
        restart_config.test_filter = Some(match previous_config.runner {
            IdeRunnerKind::GoTest => format!("^({})$", matched_tests.join("|")),
            IdeRunnerKind::Pytest => matched_tests.join(" or "),
            _ => matched_tests.join("|"),
        });
    }

    let preserved_env_keys: Vec<String> = restart_config.env_overrides.keys().cloned().collect();
    let summary = format!(
        "Restart {} changed test(s) using '{}' with the same parameters ({} arg(s), {} env override(s)).",
        matched_tests.len().max(matched_files.len()),
        previous_config.name,
        restart_config.args.len(),
        preserved_env_keys.len()
    );

    Some(ChangedTestRestartOffer {
        config_id: previous_config.id.clone(),
        config_name: previous_config.name.clone(),
        changed_files: matched_files.into_iter().collect(),
        matched_test_names: matched_tests,
        restart_config,
        preserved_args: previous_config.args.clone(),
        preserved_env_keys,
        summary,
    })
}

// ---------------------------------------------------------------------------
// OT-17.17: Provide per-test rerun commands from structured output
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PerTestRerunCommand {
    pub config_id: String,
    pub test_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suite: Option<String>,
    pub status: IdeTestCaseStatus,
    pub command_line: String,
    pub run_config: IdeRunConfig,
}

/// Generate exact, runnable per-test rerun commands from structured test results.
pub fn build_per_test_rerun_commands(
    base_config: &IdeRunConfig,
    results: &[IdeTestCaseResult],
) -> Vec<PerTestRerunCommand> {
    results
        .iter()
        .map(|tc| {
            let mut cfg = base_config.clone();
            cfg.name = format!("{}: {}", base_config.name, tc.name);
            let cmd = match base_config.runner {
                IdeRunnerKind::GoTest => {
                    let pattern = tc
                        .name
                        .split('/')
                        .map(|seg| format!("^{}$", regex::escape(seg)))
                        .collect::<Vec<_>>()
                        .join("/");
                    cfg.test_filter = Some(pattern.clone());
                    let pkg = tc
                        .suite
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .unwrap_or("./...");
                    format!(
                        "go test {} -run {}",
                        shell_quote(pkg),
                        shell_quote(&pattern)
                    )
                }
                IdeRunnerKind::CargoTest => {
                    cfg.test_filter = Some(tc.name.clone());
                    format!("cargo test {} -- --exact", shell_quote(&tc.name))
                }
                IdeRunnerKind::Pytest => {
                    let node_id = match (&tc.file, &tc.suite) {
                        (Some(f), Some(s)) if !s.is_empty() => format!("{f}::{s}::{}", tc.name),
                        (Some(f), _) => format!("{f}::{}", tc.name),
                        _ => tc.name.clone(),
                    };
                    cfg.test_filter = Some(node_id.clone());
                    format!("pytest {}", shell_quote(&node_id))
                }
                IdeRunnerKind::Vitest => {
                    cfg.test_filter = Some(tc.name.clone());
                    let file_part = tc
                        .file
                        .as_deref()
                        .map(|f| format!(" {}", shell_quote(f)))
                        .unwrap_or_default();
                    format!("npx vitest run{file_part} -t {}", shell_quote(&tc.name))
                }
                IdeRunnerKind::Jest => {
                    cfg.test_filter = Some(tc.name.clone());
                    let file_part = tc
                        .file
                        .as_deref()
                        .map(|f| format!(" {}", shell_quote(f)))
                        .unwrap_or_default();
                    format!("npx jest{file_part} -t {}", shell_quote(&tc.name))
                }
                IdeRunnerKind::Maven => {
                    let selector = match &tc.suite {
                        Some(s) if !s.is_empty() => format!("{s}#{}", tc.name),
                        _ => tc.name.clone(),
                    };
                    cfg.test_filter = Some(selector.clone());
                    format!("mvn test -Dtest={}", shell_quote(&selector))
                }
                IdeRunnerKind::Gradle => {
                    let selector = match &tc.suite {
                        Some(s) if !s.is_empty() => format!("{s}.{}", tc.name),
                        _ => tc.name.clone(),
                    };
                    cfg.test_filter = Some(selector.clone());
                    format!("./gradlew test --tests {}", shell_quote(&selector))
                }
                IdeRunnerKind::DotnetTest => {
                    let fqn = match &tc.suite {
                        Some(s) if !s.is_empty() => format!("{s}.{}", tc.name),
                        _ => tc.name.clone(),
                    };
                    cfg.test_filter = Some(fqn.clone());
                    format!(
                        "dotnet test --filter {}",
                        shell_quote(&format!("FullyQualifiedName~{fqn}"))
                    )
                }
                IdeRunnerKind::Playwright => {
                    cfg.test_filter = Some(tc.name.clone());
                    let target = match (&tc.file, tc.line) {
                        (Some(f), Some(l)) => format!(" {}", shell_quote(&format!("{f}:{l}"))),
                        (Some(f), None) => format!(" {}", shell_quote(f)),
                        _ => String::new(),
                    };
                    format!("npx playwright test{target} -g {}", shell_quote(&tc.name))
                }
                _ => {
                    cfg.test_filter = Some(tc.name.clone());
                    let base_cmd = base_config.command.as_deref().unwrap_or("test");
                    format!("{} {}", shell_quote(base_cmd), shell_quote(&tc.name))
                }
            };
            PerTestRerunCommand {
                config_id: base_config.id.clone(),
                test_name: tc.name.clone(),
                suite: tc.suite.clone(),
                status: tc.status,
                command_line: cmd,
                run_config: cfg,
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// OT-17.18: Report terminated children after stopping a compound run
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompoundChildStopStatus {
    TerminatedGracefully,
    ForceKilled,
    AlreadyExited,
    StillRunning,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompoundChildStopOutcome {
    pub config_id: String,
    pub config_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pgid: Option<u32>,
    pub status: CompoundChildStopStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompoundStopReport {
    pub compound_config_id: String,
    pub compound_config_name: String,
    pub total_children: usize,
    pub terminated_gracefully: usize,
    pub force_killed: usize,
    pub already_exited: usize,
    pub straggler_count: usize,
    pub all_stopped: bool,
    pub children: Vec<CompoundChildStopOutcome>,
    pub summary: String,
}

/// Produce a structured child-termination report after stopping a compound run.
pub fn summarize_compound_stop(
    compound_config_id: &str,
    compound_config_name: &str,
    children: Vec<CompoundChildStopOutcome>,
) -> CompoundStopReport {
    let total_children = children.len();
    let terminated_gracefully = children
        .iter()
        .filter(|c| c.status == CompoundChildStopStatus::TerminatedGracefully)
        .count();
    let force_killed = children
        .iter()
        .filter(|c| c.status == CompoundChildStopStatus::ForceKilled)
        .count();
    let already_exited = children
        .iter()
        .filter(|c| c.status == CompoundChildStopStatus::AlreadyExited)
        .count();
    let straggler_count = children
        .iter()
        .filter(|c| c.status == CompoundChildStopStatus::StillRunning)
        .count();
    let all_stopped = straggler_count == 0;

    let summary = if all_stopped {
        format!(
            "Stopped compound run '{}': {} of {} children terminated ({} graceful, {} force-killed, {} already exited).",
            compound_config_name,
            total_children,
            total_children,
            terminated_gracefully,
            force_killed,
            already_exited
        )
    } else {
        format!(
            "Compound run '{}' stop incomplete: {} child(ren) still running out of {}.",
            compound_config_name, straggler_count, total_children
        )
    };

    CompoundStopReport {
        compound_config_id: compound_config_id.to_string(),
        compound_config_name: compound_config_name.to_string(),
        total_children,
        terminated_gracefully,
        force_killed,
        already_exited,
        straggler_count,
        all_stopped,
        children,
        summary,
    }
}

// ---------------------------------------------------------------------------
// OT-17.19: Compare benchmark distributions across toolchain versions
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchmarkSampleSet {
    pub benchmark_name: String,
    pub config_id: String,
    pub toolchain_version: String,
    /// Duration samples in nanoseconds per operation.
    pub samples_ns: Vec<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DistributionStats {
    pub count: usize,
    pub min_ns: f64,
    pub median_ns: f64,
    pub mean_ns: f64,
    pub p95_ns: f64,
    pub max_ns: f64,
    pub std_dev_ns: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BenchmarkVerdict {
    Improved,
    Regressed,
    NoSignificantChange,
    InsufficientSamples,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchmarkDistributionDiff {
    pub benchmark_name: String,
    pub baseline_config_id: String,
    pub baseline_toolchain: String,
    pub candidate_config_id: String,
    pub candidate_toolchain: String,
    pub baseline: DistributionStats,
    pub candidate: DistributionStats,
    /// Percentage delta on median: negative means candidate is faster.
    pub median_delta_pct: f64,
    /// Welch's t-statistic (`(cand_mean - base_mean) / SE`).
    pub welch_t: f64,
    pub verdict: BenchmarkVerdict,
}

/// Compare benchmark timing distributions between two toolchain versions.
pub fn compare_benchmark_distributions(
    baseline_runs: &[BenchmarkSampleSet],
    candidate_runs: &[BenchmarkSampleSet],
) -> Vec<BenchmarkDistributionDiff> {
    let mut base_by_name: BTreeMap<&str, &BenchmarkSampleSet> = BTreeMap::new();
    for b in baseline_runs {
        base_by_name.insert(&b.benchmark_name, b);
    }

    let mut out = Vec::new();
    for cand in candidate_runs {
        let Some(base) = base_by_name.get(cand.benchmark_name.as_str()) else {
            continue;
        };
        let b_stats = compute_distribution(&base.samples_ns);
        let c_stats = compute_distribution(&cand.samples_ns);
        let median_delta_pct = if b_stats.median_ns > 0.0 {
            ((c_stats.median_ns - b_stats.median_ns) / b_stats.median_ns) * 100.0
        } else {
            0.0
        };
        let welch_t = compute_welch_t(&b_stats, &c_stats);
        let verdict = if b_stats.count < 3 || c_stats.count < 3 {
            BenchmarkVerdict::InsufficientSamples
        } else if welch_t.abs() >= 2.0 && median_delta_pct.abs() >= 3.0 {
            if median_delta_pct < 0.0 {
                BenchmarkVerdict::Improved
            } else {
                BenchmarkVerdict::Regressed
            }
        } else {
            BenchmarkVerdict::NoSignificantChange
        };

        out.push(BenchmarkDistributionDiff {
            benchmark_name: cand.benchmark_name.clone(),
            baseline_config_id: base.config_id.clone(),
            baseline_toolchain: base.toolchain_version.clone(),
            candidate_config_id: cand.config_id.clone(),
            candidate_toolchain: cand.toolchain_version.clone(),
            baseline: b_stats,
            candidate: c_stats,
            median_delta_pct,
            welch_t,
            verdict,
        });
    }
    out
}

fn compute_distribution(samples: &[f64]) -> DistributionStats {
    let mut vals: Vec<f64> = samples.iter().copied().filter(|v| v.is_finite()).collect();
    if vals.is_empty() {
        return DistributionStats {
            count: 0,
            min_ns: 0.0,
            median_ns: 0.0,
            mean_ns: 0.0,
            p95_ns: 0.0,
            max_ns: 0.0,
            std_dev_ns: 0.0,
        };
    }
    vals.sort_by(|a, b| a.total_cmp(b));
    let n = vals.len();
    let mean = vals.iter().sum::<f64>() / n as f64;
    let median = if n % 2 == 1 {
        vals[n / 2]
    } else {
        (vals[n / 2 - 1] + vals[n / 2]) / 2.0
    };
    let p95_idx = ((n as f64 - 1.0) * 0.95).round() as usize;
    let p95 = vals[p95_idx.min(n - 1)];
    let variance = if n > 1 {
        vals.iter()
            .map(|v| {
                let d = *v - mean;
                d * d
            })
            .sum::<f64>()
            / (n - 1) as f64
    } else {
        0.0
    };
    DistributionStats {
        count: n,
        min_ns: vals[0],
        median_ns: median,
        mean_ns: mean,
        p95_ns: p95,
        max_ns: vals[n - 1],
        std_dev_ns: variance.sqrt(),
    }
}

fn compute_welch_t(base: &DistributionStats, cand: &DistributionStats) -> f64 {
    if base.count < 2 || cand.count < 2 {
        return 0.0;
    }
    let se = ((base.std_dev_ns * base.std_dev_ns) / base.count as f64
        + (cand.std_dev_ns * cand.std_dev_ns) / cand.count as f64)
        .sqrt();
    if se <= f64::EPSILON {
        if (cand.mean_ns - base.mean_ns).abs() <= f64::EPSILON {
            0.0
        } else if cand.mean_ns > base.mean_ns {
            100.0
        } else {
            -100.0
        }
    } else {
        (cand.mean_ns - base.mean_ns) / se
    }
}

// ---------------------------------------------------------------------------
// OT-17.24: Capture a failing scratch run as an isolated test fixture
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailingScratchRunInput {
    pub scratch_name: String,
    pub language: String,
    pub config_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toolchain_id: Option<String>,
    pub source_code: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stdin: Option<String>,
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapturedScratchFixture {
    pub fixture_id: String,
    pub suggested_test_path: String,
    pub language: String,
    pub config_id: String,
    pub reproduces_exit_code: i32,
    pub test_source: String,
    pub safe_env: BTreeMap<String, String>,
    pub redacted_env_keys: Vec<String>,
    pub manifest_json: String,
}

/// Capture a failing scratch run as a standalone, secret-redacted test fixture.
pub fn capture_failing_scratch_fixture(input: &FailingScratchRunInput) -> CapturedScratchFixture {
    let slug = sanitize_slug(&input.scratch_name);
    let fixture_id = format!("scratch_fixture_{slug}");
    let mut safe_env = BTreeMap::new();
    let mut redacted_env_keys = Vec::new();
    for (k, v) in &input.env {
        if looks_like_secret_key(k) || has_embedded_creds(v) {
            redacted_env_keys.push(k.clone());
        } else {
            safe_env.insert(k.clone(), v.clone());
        }
    }

    let lang = input.language.trim().to_ascii_lowercase();
    let args_json = serde_json::to_string(&input.args).unwrap_or_else(|_| "[]".into());
    let env_json = serde_json::to_string(&safe_env).unwrap_or_else(|_| "{}".into());
    let stdin_json = serde_json::to_string(&input.stdin).unwrap_or_else(|_| "null".into());
    let (suggested_test_path, test_source) = match lang.as_str() {
        "python" | "py" => (
            format!("tests/fixtures/test_{slug}_repro.py"),
            format!(
                "# Captured failing scratch fixture: {name}\n# Config: {cfg} | Prior failing exit code: {code}\nimport json\nimport os\nimport subprocess\nimport sys\nimport tempfile\nfrom pathlib import Path\n\nSCRATCH_SOURCE = {src:?}\nSCRATCH_ARGS = json.loads({args_json:?})\nSAFE_ENV = json.loads({env_json:?})\nSCRATCH_STDIN = json.loads({stdin_json:?})\n\n\ndef test_{slug}_repro():\n    with tempfile.TemporaryDirectory(prefix=\"otto_scratch_\") as tmp:\n        script = Path(tmp) / \"{slug}.py\"\n        script.write_text(SCRATCH_SOURCE, encoding=\"utf-8\")\n        env = {{k: v for k, v in os.environ.items() if k in (\"PATH\", \"HOME\", \"TMPDIR\", \"SYSTEMROOT\")}}\n        env.update(SAFE_ENV)\n        proc = subprocess.run(\n            [sys.executable, str(script), *SCRATCH_ARGS],\n            input=SCRATCH_STDIN,\n            env=env,\n            capture_output=True,\n            text=True,\n        )\n        assert proc.returncode == 0, f\"scratch exited {{proc.returncode}}:\\nstdout={{proc.stdout}}\\nstderr={{proc.stderr}}\"\n",
                name = input.scratch_name,
                cfg = input.config_id,
                code = input.exit_code,
                src = input.source_code,
            ),
        ),
        "go" => {
            let env_lines: String = safe_env
                .iter()
                .map(|(k, v)| format!("\tcmd.Env = append(cmd.Env, {:?})\n", format!("{k}={v}")))
                .collect();
            let args_literal: String = input
                .args
                .iter()
                .map(|a| format!("{a:?}"))
                .collect::<Vec<_>>()
                .join(", ");
            let stdin_setup = match input.stdin.as_deref() {
                Some(s) => format!("\tcmd.Stdin = strings.NewReader({s:?})\n"),
                None => String::new(),
            };
            (
                format!("fixtures/{slug}_repro_test.go"),
                format!(
                    "package fixtures\n\nimport (\n\t\"os\"\n\t\"os/exec\"\n\t\"path/filepath\"\n\t\"strings\"\n\t\"testing\"\n)\n\n// Captured failing scratch fixture: {name} (config {cfg}, prior exit {code})\nfunc TestRepro_{slug}(t *testing.T) {{\n\tscratchSource := {src:?}\n\tscript := filepath.Join(t.TempDir(), \"main.go\")\n\tif err := os.WriteFile(script, []byte(scratchSource), 0o600); err != nil {{\n\t\tt.Fatalf(\"write scratch: %v\", err)\n\t}}\n\tcmdArgs := append([]string{{\"run\", script}}, []string{{{args_literal}}}...)\n\tcmd := exec.Command(\"go\", cmdArgs...)\n\tcmd.Env = []string{{\"PATH=\" + os.Getenv(\"PATH\"), \"HOME=\" + os.Getenv(\"HOME\")}}\n{env_lines}{stdin_setup}\tout, err := cmd.CombinedOutput()\n\tif err != nil {{\n\t\tt.Fatalf(\"scratch repro failed: %v\\n%s\", err, string(out))\n\t}}\n}}\n",
                    name = input.scratch_name,
                    cfg = input.config_id,
                    code = input.exit_code,
                    src = input.source_code,
                ),
            )
        }
        "rust" | "rs" => {
            let env_lines: String = safe_env
                .iter()
                .map(|(k, v)| format!("    run_cmd.env({k:?}, {v:?});\n"))
                .collect();
            let arg_lines: String = input
                .args
                .iter()
                .map(|a| format!("    run_cmd.arg({a:?});\n"))
                .collect();
            (
                format!("tests/{slug}_repro.rs"),
                format!(
                    "// Captured failing scratch fixture: {name} (config {cfg}, prior exit {code})\n#[test]\nfn repro_{slug}() {{\n    let dir = std::env::temp_dir().join(format!(\"otto_scratch_{slug}_{{}}\", std::process::id()));\n    let _ = std::fs::create_dir_all(&dir);\n    let src_path = dir.join(\"main.rs\");\n    let bin_path = dir.join(\"scratch_bin\");\n    std::fs::write(&src_path, {src:?}).expect(\"write scratch source\");\n    let build = std::process::Command::new(\"rustc\")\n        .arg(&src_path)\n        .arg(\"-o\")\n        .arg(&bin_path)\n        .output()\n        .expect(\"run rustc\");\n    assert!(build.status.success(), \"rustc failed: {{}}\", String::from_utf8_lossy(&build.stderr));\n    let mut run_cmd = std::process::Command::new(&bin_path);\n    run_cmd.env_clear();\n    if let Ok(path) = std::env::var(\"PATH\") {{ run_cmd.env(\"PATH\", path); }}\n{env_lines}{arg_lines}    let out = run_cmd.output().expect(\"execute scratch binary\");\n    let _ = std::fs::remove_dir_all(&dir);\n    assert!(out.status.success(), \"scratch exited {{:?}}\\nstdout={{}}\\nstderr={{}}\", out.status.code(), String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));\n}}\n",
                    name = input.scratch_name,
                    cfg = input.config_id,
                    code = input.exit_code,
                    src = input.source_code,
                ),
            )
        }
        _ => (
            format!("tests/fixtures/{slug}.repro.test.ts"),
            format!(
                "// Captured failing scratch fixture: {name} (config {cfg}, prior exit {code})\nimport assert from 'node:assert/strict';\nimport {{ spawnSync }} from 'node:child_process';\nimport {{ mkdtempSync, rmSync, writeFileSync }} from 'node:fs';\nimport {{ tmpdir }} from 'node:os';\nimport {{ join }} from 'node:path';\nimport {{ test }} from 'node:test';\n\nconst SCRATCH_SOURCE = {src:?};\nconst SCRATCH_ARGS: string[] = {args_json};\nconst SAFE_ENV: Record<string, string> = {env_json};\nconst SCRATCH_STDIN: string | null = {stdin_json};\n\ntest('repro {slug}', () => {{\n  const dir = mkdtempSync(join(tmpdir(), 'otto-scratch-'));\n  try {{\n    const script = join(dir, '{slug}.mjs');\n    writeFileSync(script, SCRATCH_SOURCE, 'utf8');\n    const res = spawnSync(process.execPath, [script, ...SCRATCH_ARGS], {{\n      input: SCRATCH_STDIN ?? undefined,\n      env: {{ PATH: process.env.PATH ?? '', ...SAFE_ENV }},\n      encoding: 'utf8',\n    }});\n    assert.equal(res.status, 0, `scratch exited ${{res.status}}:\\nstdout=${{res.stdout}}\\nstderr=${{res.stderr}}`);\n  }} finally {{\n    rmSync(dir, {{ recursive: true, force: true }});\n  }}\n}});\n",
                name = input.scratch_name,
                cfg = input.config_id,
                code = input.exit_code,
                src = input.source_code,
            ),
        ),
    };

    let manifest = serde_json::json!({
        "fixture_id": fixture_id,
        "scratch_name": input.scratch_name,
        "language": input.language,
        "config_id": input.config_id,
        "toolchain_id": input.toolchain_id,
        "args": input.args,
        "safe_env": safe_env,
        "redacted_env_keys": redacted_env_keys,
        "stdin": input.stdin,
        "exit_code": input.exit_code,
        "stdout": input.stdout,
        "stderr": input.stderr,
    });

    CapturedScratchFixture {
        fixture_id,
        suggested_test_path,
        language: input.language.clone(),
        config_id: input.config_id.clone(),
        reproduces_exit_code: input.exit_code,
        test_source,
        safe_env,
        redacted_env_keys,
        manifest_json: serde_json::to_string_pretty(&manifest).unwrap_or_default(),
    }
}

// ---------------------------------------------------------------------------
// OT-17.25: Explain why a remote target cannot use a local runner
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteRunnerIncompatibility {
    pub config_id: String,
    pub config_name: String,
    pub incompatible: bool,
    pub reason_code: String,
    pub headline: String,
    pub explanation: String,
    pub alternatives: Vec<String>,
}

/// Explain why a remote SSH target cannot execute a local-only runner or host-local SDK path.
pub fn explain_remote_local_runner_incompatibility(
    target: &IdeTargetSpec,
    config: &IdeRunConfig,
) -> RemoteRunnerIncompatibility {
    if target.kind != IdeTargetKind::Ssh {
        return RemoteRunnerIncompatibility {
            config_id: config.id.clone(),
            config_name: config.name.clone(),
            incompatible: false,
            reason_code: "compatible".into(),
            headline: "Runner is compatible with local target".into(),
            explanation: "The selected target runs locally on this machine.".into(),
            alternatives: Vec::new(),
        };
    }

    match config.runner {
        IdeRunnerKind::UnityAttach => RemoteRunnerIncompatibility {
            config_id: config.id.clone(),
            config_name: config.name.clone(),
            incompatible: true,
            reason_code: "unity_editor_local_only".into(),
            headline: "Unity Editor attach requires a local macOS/desktop target".into(),
            explanation: format!(
                "Configuration '{}' uses UnityAttach, which discovers Library/EditorInstance.json and connects to the Unity Editor's local loopback Soft Debugger socket (56000 + pid % 1000). Remote SSH target '{}' cannot reach a local Unity Editor process.",
                config.name, target.root
            ),
            alternatives: vec![
                "Switch to a Local target pointing at the Unity project on this machine.".into(),
                "Use a .NET / C# remote runner or build-only configuration on the SSH host.".into(),
            ],
        },
        IdeRunnerKind::Xcode => RemoteRunnerIncompatibility {
            config_id: config.id.clone(),
            config_name: config.name.clone(),
            incompatible: true,
            reason_code: "xcode_local_macos_only".into(),
            headline: "Xcode runner requires local macOS Xcode & iOS Simulators".into(),
            explanation: format!(
                "Configuration '{}' uses the Xcode runner, which relies on local macOS xcrun/simctl and CoreSimulator. Remote SSH target '{}' cannot drive local Apple simulators.",
                config.name, target.root
            ),
            alternatives: vec![
                "Switch the workspace target to Local macOS to run Xcode builds and simulators."
                    .into(),
                "Use SwiftPM (`swift test`) via a Custom remote runner on Linux SSH hosts.".into(),
            ],
        },
        _ => {
            if let Some(sdk) = config.sdk_path.as_deref() {
                if sdk.starts_with("/Applications/")
                    || sdk.starts_with("/Users/")
                    || sdk.starts_with("/opt/homebrew/")
                {
                    return RemoteRunnerIncompatibility {
                        config_id: config.id.clone(),
                        config_name: config.name.clone(),
                        incompatible: true,
                        reason_code: "local_host_sdk_path".into(),
                        headline: "Configuration references a local macOS SDK path on a remote SSH target".into(),
                        explanation: format!(
                            "Configuration '{}' pins sdk_path '{}', which is a local host path unavailable on remote SSH target '{}'.",
                            config.name, sdk, target.root
                        ),
                        alternatives: vec![
                            "Clear sdk_path so Otto resolves the remote host's installed toolchain.".into(),
                            "Select an SDK detected on the remote SSH host in Toolchains.".into(),
                        ],
                    };
                }
            }
            RemoteRunnerIncompatibility {
                config_id: config.id.clone(),
                config_name: config.name.clone(),
                incompatible: false,
                reason_code: "compatible".into(),
                headline: "Runner is compatible with remote SSH target".into(),
                explanation: format!(
                    "Configuration '{}' ({:?}) can execute directly on remote target '{}'.",
                    config.name, config.runner, target.root
                ),
                alternatives: Vec::new(),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Internal Helpers
// ---------------------------------------------------------------------------

fn looks_like_secret_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    [
        "SECRET",
        "TOKEN",
        "PASSWORD",
        "PASSWD",
        "API_KEY",
        "APIKEY",
        "PRIVATE_KEY",
        "ACCESS_KEY",
        "AUTH",
        "CREDENTIAL",
        "SIGNING_KEY",
        "CLIENT_KEY",
    ]
    .iter()
    .any(|needle| upper.contains(needle))
}

fn has_embedded_creds(val: &str) -> bool {
    if let Some((_, rest)) = val.split_once("://") {
        if let Some((authority, _)) = rest.split_once('/') {
            return authority.contains('@') && authority.contains(':');
        }
        return rest.contains('@') && rest.contains(':');
    }
    false
}

fn normalize_rel_path(path: &str) -> String {
    path.trim()
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_string()
}

fn shell_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | ':' | '='))
    {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

fn sanitize_slug(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        "scratch".to_string()
    } else {
        trimmed.to_string()
    }
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{IdeEcosystemKind, IdeEnvVarEntry};

    fn sample_sdk(eco: IdeEcosystemKind, version: &str, path: &str) -> IdeDetectedSdk {
        IdeDetectedSdk {
            ecosystem: eco,
            name: format!("{} {version}", eco.as_str()),
            subtitle: String::new(),
            version: version.into(),
            arch: "arm64".into(),
            home_path: path.into(),
            bin_path: format!("{path}/bin"),
            path: path.into(),
            source: "system".into(),
            valid: true,
        }
    }

    #[test]
    fn guard_identifies_config_and_preserves_prior_session_when_toolchain_unavailable() {
        let sdks = vec![sample_sdk(IdeEcosystemKind::Go, "1.24.1", "/usr/local/go")];
        let cfg_ok = IdeRunConfig {
            id: "cfg-go-ok".into(),
            name: "API Unit Tests".into(),
            runner: IdeRunnerKind::GoTest,
            toolchain_id: Some("go:1.24.1".into()),
            ..IdeRunConfig::default()
        };
        let cfg_missing = IdeRunConfig {
            id: "cfg-rust-missing".into(),
            name: "Bench Suite (Rust 1.99)".into(),
            runner: IdeRunnerKind::CargoTest,
            toolchain_id: Some("rust:1.99.0".into()),
            ..IdeRunConfig::default()
        };

        let mut guard = RunSessionGuard::default();
        let first = guard.try_launch_config(&cfg_ok, &sdks, "sess-1");
        assert!(matches!(first, ConfigLaunchDecision::Accepted { .. }));

        let second = guard.try_launch_config(&cfg_missing, &sdks, "sess-2");
        match second {
            ConfigLaunchDecision::RejectedPreservingPrior {
                failed_config_id,
                failed_config_name,
                missing_toolchain,
                preserved_session,
                ..
            } => {
                assert_eq!(failed_config_id, "cfg-rust-missing");
                assert_eq!(failed_config_name, "Bench Suite (Rust 1.99)");
                assert_eq!(missing_toolchain, "rust:1.99.0");
                let prior = preserved_session.expect("prior session preserved");
                assert_eq!(prior.session_id, "sess-1");
                assert_eq!(prior.config_id, "cfg-go-ok");
            }
            other => panic!("expected rejection preserving prior session, got {other:?}"),
        }
        assert_eq!(guard.active().unwrap().session_id, "sess-1");
    }

    #[test]
    fn ot_17_04_inherited_env_overrides_never_expose_secret_values() {
        let project_env = IdeProjectEnvironment {
            env_vars: vec![
                IdeEnvVarEntry {
                    key: "API_TOKEN".into(),
                    value: Some("sk-live-super-secret-value".into()),
                    secret: true,
                    has_secret: true,
                },
                IdeEnvVarEntry {
                    key: "LOG_LEVEL".into(),
                    value: Some("info".into()),
                    secret: false,
                    has_secret: false,
                },
            ],
            ..IdeProjectEnvironment::default()
        };
        let cfg = IdeRunConfig {
            id: "cfg-1".into(),
            name: "Service".into(),
            env_overrides: BTreeMap::from([
                ("LOG_LEVEL".into(), "debug".into()),
                ("API_TOKEN".into(), "override-secret-value".into()),
            ]),
            ..IdeRunConfig::default()
        };
        let shell = BTreeMap::from([("LOG_LEVEL".into(), "warn".into())]);
        let dotenv = BTreeMap::from([(
            "DATABASE_URL".into(),
            "postgres://admin:topsecret@localhost:5432/app".into(),
        )]);

        let preview =
            resolve_inherited_env_overrides(&cfg, &project_env, &shell, &dotenv, &BTreeMap::new());
        let token_row = preview.rows.iter().find(|r| r.key == "API_TOKEN").unwrap();
        assert!(token_row.is_secret);
        assert_eq!(token_row.display_value, MASKED_SECRET_DISPLAY);
        assert!(token_row.value_preview.is_none());
        assert_eq!(token_row.effective_layer, EnvLayerSource::RunConfig);
        assert_eq!(
            token_row.overridden_layers,
            vec![EnvLayerSource::ProjectEnv]
        );

        let db_row = preview
            .rows
            .iter()
            .find(|r| r.key == "DATABASE_URL")
            .unwrap();
        assert!(db_row.is_secret);
        assert!(!db_row.display_value.contains("topsecret"));

        let log_row = preview.rows.iter().find(|r| r.key == "LOG_LEVEL").unwrap();
        assert!(!log_row.is_secret);
        assert_eq!(log_row.display_value, "debug");
        assert_eq!(
            log_row.overridden_layers,
            vec![EnvLayerSource::Shell, EnvLayerSource::ProjectEnv]
        );
    }

    #[test]
    fn ot_17_05_compare_run_configs_field_by_field_masks_secrets() {
        let left = IdeRunConfig {
            id: "cfg-a".into(),
            name: "Local Go".into(),
            runner: IdeRunnerKind::GoTest,
            toolchain_id: Some("go:1.24.1".into()),
            env_overrides: BTreeMap::from([
                ("ENV".into(), "dev".into()),
                ("API_SECRET".into(), "secret-a".into()),
            ]),
            ..IdeRunConfig::default()
        };
        let right = IdeRunConfig {
            id: "cfg-b".into(),
            name: "Staging Go".into(),
            runner: IdeRunnerKind::GoTest,
            toolchain_id: Some("go:1.25.0".into()),
            env_overrides: BTreeMap::from([
                ("ENV".into(), "staging".into()),
                ("API_SECRET".into(), "secret-b".into()),
            ]),
            ..IdeRunConfig::default()
        };
        let diff = compare_run_configs(&left, &right, &BTreeSet::new());
        assert!(!diff.identical);
        assert!(diff
            .changed_fields
            .iter()
            .any(|f| f.field == "toolchain_id"));
        let sec = diff
            .env_diffs
            .iter()
            .find(|e| e.key == "API_SECRET")
            .unwrap();
        assert_eq!(sec.kind, EnvKeyDiffKind::Changed);
        assert_eq!(sec.left_display.as_deref(), Some(MASKED_SECRET_DISPLAY));
        assert_eq!(sec.right_display.as_deref(), Some(MASKED_SECRET_DISPLAY));
    }

    #[test]
    fn ot_17_06_detects_stale_port_before_debug_launch() {
        let launch = IdeDebugLaunchSpec {
            program: "cmd/api".into(),
            attach_port: Some(9229),
            ..IdeDebugLaunchSpec::default()
        };
        let occupants = vec![PortOccupantRecord {
            port: 9229,
            pid: Some(42100),
            process_name: "dlv".into(),
            config_id: Some("cfg-old".into()),
            from_prior_session: true,
        }];
        let res = detect_stale_port_assignment("cfg-new", &launch, &occupants, false).unwrap();
        assert_eq!(res.status, StalePortStatus::OccupiedByStaleSession);
        assert!(res.blocks_launch);
        assert_eq!(res.suggested_free_port, Some(9230));
    }

    #[test]
    fn ot_17_07_and_17_17_changed_test_restart_and_per_test_commands() {
        let cfg = IdeRunConfig {
            id: "cfg-go".into(),
            name: "Auth Tests".into(),
            runner: IdeRunnerKind::GoTest,
            args: vec!["-v".into(), "-race".into()],
            env_overrides: BTreeMap::from([("AUTH_MODE".into(), "strict".into())]),
            ..IdeRunConfig::default()
        };
        let results = vec![IdeTestCaseResult {
            name: "TestVerifyJwt/expired".into(),
            suite: Some("./pkg/auth".into()),
            status: IdeTestCaseStatus::Failed,
            duration_ms: Some(18),
            file: Some("pkg/auth/jwt_test.go".into()),
            line: Some(42),
            message: Some("token expired".into()),
        }];

        let offer = plan_changed_test_restart(&cfg, &results, &["pkg/auth/jwt_test.go".into()])
            .expect("should offer restart");
        assert_eq!(offer.preserved_args, vec!["-v", "-race"]);
        assert_eq!(offer.preserved_env_keys, vec!["AUTH_MODE"]);
        assert_eq!(offer.matched_test_names, vec!["TestVerifyJwt/expired"]);

        let cmds = build_per_test_rerun_commands(&cfg, &results);
        assert_eq!(cmds.len(), 1);
        assert!(cmds[0].command_line.contains("go test ./pkg/auth -run"));
        assert!(cmds[0].command_line.contains("^TestVerifyJwt$/^expired$"));
    }

    #[test]
    fn ot_17_05_compare_run_configs_distinguishes_arg_boundaries() {
        let left = IdeRunConfig {
            id: "cfg-1".into(),
            name: "Same".into(),
            runner: IdeRunnerKind::Custom,
            args: vec!["a b".into()],
            ..IdeRunConfig::default()
        };
        let right = IdeRunConfig {
            id: "cfg-2".into(),
            name: "Same".into(),
            runner: IdeRunnerKind::Custom,
            args: vec!["a".into(), "b".into()],
            ..IdeRunConfig::default()
        };
        let diff = compare_run_configs(&left, &right, &BTreeSet::new());
        assert!(!diff.identical);
        let args_diff = diff
            .changed_fields
            .iter()
            .find(|f| f.field == "args")
            .expect("args should differ");
        assert_ne!(args_diff.left_value, args_diff.right_value);
    }

    #[test]
    fn ot_17_18_compound_stop_report_counts_children() {
        let rep = summarize_compound_stop(
            "cfg-compound",
            "Full Stack",
            vec![
                CompoundChildStopOutcome {
                    config_id: "api".into(),
                    config_name: "API".into(),
                    pid: Some(1001),
                    pgid: Some(1001),
                    status: CompoundChildStopStatus::TerminatedGracefully,
                    exit_code: Some(0),
                    elapsed_ms: 45,
                },
                CompoundChildStopOutcome {
                    config_id: "worker".into(),
                    config_name: "Worker".into(),
                    pid: Some(1002),
                    pgid: Some(1002),
                    status: CompoundChildStopStatus::ForceKilled,
                    exit_code: Some(-9),
                    elapsed_ms: 3005,
                },
            ],
        );
        assert!(rep.all_stopped);
        assert_eq!(rep.terminated_gracefully, 1);
        assert_eq!(rep.force_killed, 1);
        assert_eq!(rep.total_children, 2);
    }

    #[test]
    fn ot_17_19_compare_benchmark_distributions_detects_improvement() {
        let base = vec![BenchmarkSampleSet {
            benchmark_name: "bench_parse".into(),
            config_id: "cfg-rust-185".into(),
            toolchain_version: "rust:1.85.0".into(),
            samples_ns: vec![1000.0, 1020.0, 990.0, 1010.0, 1005.0],
        }];
        let cand = vec![BenchmarkSampleSet {
            benchmark_name: "bench_parse".into(),
            config_id: "cfg-rust-186".into(),
            toolchain_version: "rust:1.86.0".into(),
            samples_ns: vec![780.0, 795.0, 770.0, 785.0, 790.0],
        }];
        let diffs = compare_benchmark_distributions(&base, &cand);
        assert_eq!(diffs.len(), 1);
        assert_eq!(diffs[0].verdict, BenchmarkVerdict::Improved);
        assert!(diffs[0].median_delta_pct < -20.0);
    }

    #[test]
    fn ot_17_24_capture_failing_scratch_redacts_secrets() {
        let fx = capture_failing_scratch_fixture(&FailingScratchRunInput {
            scratch_name: "Parse Invoice".into(),
            language: "python".into(),
            config_id: "cfg-py".into(),
            toolchain_id: Some("python:3.12".into()),
            source_code: "assert 1 == 2".into(),
            args: vec!["--strict".into()],
            env: BTreeMap::from([
                ("STRIPE_API_KEY".into(), "sk_test_12345".into()),
                ("MODE".into(), "repro".into()),
            ]),
            stdin: None,
            exit_code: 1,
            stdout: String::new(),
            stderr: "AssertionError".into(),
        });
        assert_eq!(fx.reproduces_exit_code, 1);
        assert_eq!(fx.redacted_env_keys, vec!["STRIPE_API_KEY"]);
        assert!(!fx.manifest_json.contains("sk_test_12345"));
        assert!(!fx.test_source.contains("sk_test_12345"));
        assert!(fx.test_source.contains("subprocess.run"));
        assert!(fx.test_source.contains("proc.returncode == 0"));
        assert!(fx.suggested_test_path.ends_with(".py"));
    }

    #[test]
    fn ot_17_25_explains_remote_target_local_runner_incompatibility() {
        let remote = IdeTargetSpec {
            kind: IdeTargetKind::Ssh,
            root: "/srv/unity-game".into(),
            ..IdeTargetSpec::default()
        };
        let cfg = IdeRunConfig {
            id: "cfg-unity".into(),
            name: "Attach Unity".into(),
            runner: IdeRunnerKind::UnityAttach,
            ..IdeRunConfig::default()
        };
        let exp = explain_remote_local_runner_incompatibility(&remote, &cfg);
        assert!(exp.incompatible);
        assert_eq!(exp.reason_code, "unity_editor_local_only");
        assert!(!exp.alternatives.is_empty());
    }
}
