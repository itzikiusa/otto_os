//! Model/effort negotiation, removed-model launch checks, reasoning
//! acknowledgement tracking, subagent tool availability comparison,
//! modality-based equivalent model suggestions, time-to-first-useful-response
//! comparisons, and ack-gated in-place model/effort changes
//! (OT-04.09, OT-04.10, OT-04.11, OT-04.14, OT-04.22, OT-04.23, OT-04.26).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// OT-04.09 — Offer to map unsupported effort levels to a confirmed alternative
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffortMappingDirection {
    Exact,
    Downgrade,
    Upgrade,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffortMappingProposal {
    pub requested_effort: String,
    pub target_provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_model: Option<String>,
    pub supported_efforts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_effort: Option<String>,
    pub direction: EffortMappingDirection,
    pub requires_confirmation: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_effort: Option<String>,
    pub explanation: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum EffortMappingOutcome {
    SupportedDirectly {
        effort: String,
    },
    NeedsConfirmation(EffortMappingProposal),
    ProviderUnavailable {
        target_provider: String,
        reason: String,
    },
    NoEffortControl {
        target_provider: String,
        requested_effort: String,
    },
}

fn effort_rank(raw: &str) -> Option<i32> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "none" | "off" => Some(0),
        "minimal" => Some(1),
        "low" => Some(2),
        "medium" | "default" => Some(3),
        "high" => Some(4),
        "xhigh" | "extra_high" => Some(5),
        "max" => Some(6),
        "persistent" => Some(7),
        _ => None,
    }
}

/// Evaluate `requested_effort` against a destination's `supported_efforts`.
/// When unsupported, proposes the closest confirmed alternative (preferring
/// the nearest supported lower tier on tie) and NEVER silently applies it
/// without confirmation (OT-04.09).
pub fn propose_effort_mapping(
    requested_effort: &str,
    target_provider: &str,
    target_account_id: Option<&str>,
    target_model: Option<&str>,
    supported_efforts: &[String],
    provider_available: bool,
) -> EffortMappingOutcome {
    if !provider_available {
        return EffortMappingOutcome::ProviderUnavailable {
            target_provider: target_provider.to_string(),
            reason: format!(
                "Provider '{target_provider}' is unavailable; cannot negotiate effort '{requested_effort}'."
            ),
        };
    }

    let wanted = requested_effort.trim();
    if let Some(exact) = supported_efforts
        .iter()
        .find(|e| e.eq_ignore_ascii_case(wanted))
    {
        return EffortMappingOutcome::SupportedDirectly {
            effort: exact.clone(),
        };
    }

    if supported_efforts.is_empty() {
        return EffortMappingOutcome::NoEffortControl {
            target_provider: target_provider.to_string(),
            requested_effort: wanted.to_string(),
        };
    }

    let wanted_rank = effort_rank(wanted).unwrap_or(3);
    let best = supported_efforts
        .iter()
        .min_by_key(|cand| {
            let r = effort_rank(cand).unwrap_or(3);
            let dist = (r - wanted_rank).abs();
            // Prefer nearest lower tier (downgrade) before upgrading on equal distance.
            let tie_break = if r <= wanted_rank { 0 } else { 1 };
            (dist, tie_break)
        })
        .cloned();

    let direction = match best.as_deref().and_then(effort_rank) {
        Some(r) if r < wanted_rank => EffortMappingDirection::Downgrade,
        Some(r) if r > wanted_rank => EffortMappingDirection::Upgrade,
        _ => EffortMappingDirection::Exact,
    };

    let explanation = match &best {
        Some(alt) => format!(
            "Target '{target_provider}' does not support reasoning effort '{wanted}' (supports: {}). Confirm mapping to '{alt}' before launching.",
            supported_efforts.join(", ")
        ),
        None => format!("Target '{target_provider}' has no compatible effort alternative."),
    };

    EffortMappingOutcome::NeedsConfirmation(EffortMappingProposal {
        requested_effort: wanted.to_string(),
        target_provider: target_provider.to_string(),
        target_account_id: target_account_id.map(str::to_string),
        target_model: target_model.map(str::to_string),
        supported_efforts: supported_efforts.to_vec(),
        suggested_effort: best,
        direction,
        requires_confirmation: true,
        confirmed_effort: None,
        explanation,
    })
}

/// Confirm an [`EffortMappingProposal`] with an explicitly chosen supported
/// alternative (OT-04.09).
pub fn confirm_effort_mapping(
    proposal: &EffortMappingProposal,
    chosen_effort: &str,
) -> Result<EffortMappingProposal, String> {
    let trimmed = chosen_effort.trim();
    let matched = proposal
        .supported_efforts
        .iter()
        .find(|e| e.eq_ignore_ascii_case(trimmed))
        .ok_or_else(|| {
            format!(
                "Effort '{trimmed}' is not supported by '{}' (allowed: {}).",
                proposal.target_provider,
                proposal.supported_efforts.join(", ")
            )
        })?;
    let mut confirmed = proposal.clone();
    confirmed.confirmed_effort = Some(matched.clone());
    confirmed.requires_confirmation = false;
    Ok(confirmed)
}

// ---------------------------------------------------------------------------
// OT-04.22 — Offer equivalent-model suggestions based on required modalities
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelModality {
    Text,
    Vision,
    Code,
    ToolCalling,
    StructuredJson,
    Reasoning,
    Audio,
    LongContext,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelTier {
    Fast,
    Balanced,
    Frontier,
}

impl ModelTier {
    fn rank(self) -> i32 {
        match self {
            Self::Fast => 0,
            Self::Balanced => 1,
            Self::Frontier => 2,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogModelDescriptor {
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub model_id: String,
    pub display_name: String,
    pub modalities: Vec<ModelModality>,
    pub context_window: usize,
    pub tier: ModelTier,
    pub provider_available: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EquivalentModelSuggestion {
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub model_id: String,
    pub display_name: String,
    pub tier: ModelTier,
    pub context_window: usize,
    pub matched_modalities: Vec<ModelModality>,
    pub extra_modalities: Vec<ModelModality>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisqualifiedModelCandidate {
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub model_id: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EquivalentModelReport {
    pub required_modalities: Vec<ModelModality>,
    pub min_context_window: usize,
    pub suggestions: Vec<EquivalentModelSuggestion>,
    pub disqualified: Vec<DisqualifiedModelCandidate>,
}

/// Suggest equivalent available models satisfying all `required_modalities` and
/// `min_context_window`, ranked by tier proximity and context coverage
/// (OT-04.22).
pub fn suggest_equivalent_models(
    required_modalities: &[ModelModality],
    min_context_window: usize,
    preferred_tier: ModelTier,
    catalog: &[CatalogModelDescriptor],
    excluded_model_id: Option<&str>,
) -> EquivalentModelReport {
    let required_set: BTreeSet<ModelModality> = required_modalities.iter().copied().collect();
    let mut ranked: Vec<(i32, usize, EquivalentModelSuggestion)> = Vec::new();
    let mut disqualified: Vec<DisqualifiedModelCandidate> = Vec::new();

    for desc in catalog {
        if excluded_model_id.is_some_and(|ex| ex.eq_ignore_ascii_case(&desc.model_id)) {
            continue;
        }
        if !desc.provider_available {
            disqualified.push(DisqualifiedModelCandidate {
                provider: desc.provider.clone(),
                account_id: desc.account_id.clone(),
                model_id: desc.model_id.clone(),
                reason: format!("Provider '{}' is unavailable.", desc.provider),
            });
            continue;
        }
        let offered: BTreeSet<ModelModality> = desc.modalities.iter().copied().collect();
        let missing: Vec<ModelModality> = required_set.difference(&offered).copied().collect();
        if !missing.is_empty() {
            disqualified.push(DisqualifiedModelCandidate {
                provider: desc.provider.clone(),
                account_id: desc.account_id.clone(),
                model_id: desc.model_id.clone(),
                reason: format!("Missing required modalities: {:?}.", missing),
            });
            continue;
        }
        if desc.context_window < min_context_window {
            disqualified.push(DisqualifiedModelCandidate {
                provider: desc.provider.clone(),
                account_id: desc.account_id.clone(),
                model_id: desc.model_id.clone(),
                reason: format!(
                    "Context window {} is smaller than required {}.",
                    desc.context_window, min_context_window
                ),
            });
            continue;
        }

        let matched: Vec<ModelModality> = required_set.iter().copied().collect();
        let extra: Vec<ModelModality> = offered.difference(&required_set).copied().collect();
        let tier_delta = (desc.tier.rank() - preferred_tier.rank()).abs();
        let reason = format!(
            "{} ({}) covers all {} required modality(ies) with a {}t window.",
            desc.display_name,
            desc.provider,
            matched.len(),
            desc.context_window
        );

        ranked.push((
            tier_delta,
            desc.context_window,
            EquivalentModelSuggestion {
                provider: desc.provider.clone(),
                account_id: desc.account_id.clone(),
                model_id: desc.model_id.clone(),
                display_name: desc.display_name.clone(),
                tier: desc.tier,
                context_window: desc.context_window,
                matched_modalities: matched,
                extra_modalities: extra,
                reason,
            },
        ));
    }

    ranked.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| a.2.model_id.cmp(&b.2.model_id))
    });

    EquivalentModelReport {
        required_modalities: required_modalities.to_vec(),
        min_context_window,
        suggestions: ranked.into_iter().map(|(_, _, s)| s).collect(),
        disqualified,
    }
}

// ---------------------------------------------------------------------------
// OT-04.10 — Detect a model removed between scheduling and launch
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledModelBinding {
    pub job_id: String,
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub scheduled_model: String,
    pub required_modalities: Vec<ModelModality>,
    pub min_context_window: usize,
    pub preferred_tier: ModelTier,
    pub scheduled_at_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduledModelStatus {
    Available,
    ModelRemoved,
    ProviderUnavailable,
    CatalogUnavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledModelLaunchCheck {
    pub job_id: String,
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub scheduled_model: String,
    pub status: ScheduledModelStatus,
    pub can_launch: bool,
    pub replacement_suggestions: Vec<EquivalentModelSuggestion>,
    pub message: String,
}

/// Verify at launch time that a scheduled job's model still exists in its
/// isolated account's live catalog (OT-04.10). Distinguishes provider
/// unavailability from catalog removal and attaches modality-compatible
/// replacements.
pub fn detect_removed_scheduled_model(
    binding: &ScheduledModelBinding,
    live_account_catalog: Option<&[CatalogModelDescriptor]>,
    provider_available: bool,
) -> ScheduledModelLaunchCheck {
    if !provider_available {
        return ScheduledModelLaunchCheck {
            job_id: binding.job_id.clone(),
            provider: binding.provider.clone(),
            account_id: binding.account_id.clone(),
            scheduled_model: binding.scheduled_model.clone(),
            status: ScheduledModelStatus::ProviderUnavailable,
            can_launch: false,
            replacement_suggestions: Vec::new(),
            message: format!(
                "Cannot launch job '{}': provider '{}' is unavailable; scheduled model '{}' was not verified.",
                binding.job_id, binding.provider, binding.scheduled_model
            ),
        };
    }

    let Some(catalog) = live_account_catalog else {
        return ScheduledModelLaunchCheck {
            job_id: binding.job_id.clone(),
            provider: binding.provider.clone(),
            account_id: binding.account_id.clone(),
            scheduled_model: binding.scheduled_model.clone(),
            status: ScheduledModelStatus::CatalogUnavailable,
            can_launch: false,
            replacement_suggestions: Vec::new(),
            message: format!(
                "Cannot verify scheduled model '{}' for job '{}': account catalog is unavailable.",
                binding.scheduled_model, binding.job_id
            ),
        };
    };

    let present = catalog.iter().any(|m| {
        m.provider == binding.provider
            && m.account_id == binding.account_id
            && m.provider_available
            && m.model_id.eq_ignore_ascii_case(&binding.scheduled_model)
    });

    if present {
        return ScheduledModelLaunchCheck {
            job_id: binding.job_id.clone(),
            provider: binding.provider.clone(),
            account_id: binding.account_id.clone(),
            scheduled_model: binding.scheduled_model.clone(),
            status: ScheduledModelStatus::Available,
            can_launch: true,
            replacement_suggestions: Vec::new(),
            message: format!(
                "Scheduled model '{}' is still available on '{}'.",
                binding.scheduled_model, binding.provider
            ),
        };
    }

    // Suggest replacements scoped to the same isolated account first.
    let same_account: Vec<CatalogModelDescriptor> = catalog
        .iter()
        .filter(|m| m.provider == binding.provider && m.account_id == binding.account_id)
        .cloned()
        .collect();
    let report = suggest_equivalent_models(
        &binding.required_modalities,
        binding.min_context_window,
        binding.preferred_tier,
        &same_account,
        Some(&binding.scheduled_model),
    );

    ScheduledModelLaunchCheck {
        job_id: binding.job_id.clone(),
        provider: binding.provider.clone(),
        account_id: binding.account_id.clone(),
        scheduled_model: binding.scheduled_model.clone(),
        status: ScheduledModelStatus::ModelRemoved,
        can_launch: false,
        replacement_suggestions: report.suggestions,
        message: format!(
            "Scheduled model '{}' was removed from '{}' between scheduling and launch; confirm a replacement model before running job '{}'.",
            binding.scheduled_model, binding.provider, binding.job_id
        ),
    }
}

// ---------------------------------------------------------------------------
// OT-04.11 — Show whether the provider acknowledged the requested reasoning level
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningAckStatus {
    NotRequested,
    PendingAcknowledgement,
    Acknowledged,
    OverriddenByProvider,
    DroppedUnsupported,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReasoningAckRecord {
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub turn_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acknowledged_level: Option<String>,
    pub status: ReasoningAckStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acknowledged_at_ms: Option<i64>,
    pub summary: String,
}

/// Begin tracking a requested reasoning effort for `turn_id` before the
/// provider acknowledges it (OT-04.11).
pub fn record_reasoning_request(
    provider: &str,
    account_id: Option<&str>,
    turn_id: &str,
    requested_level: Option<&str>,
) -> ReasoningAckRecord {
    match requested_level.map(str::trim).filter(|s| !s.is_empty()) {
        Some(level) => ReasoningAckRecord {
            provider: provider.to_string(),
            account_id: account_id.map(str::to_string),
            turn_id: turn_id.to_string(),
            requested_level: Some(level.to_string()),
            acknowledged_level: None,
            status: ReasoningAckStatus::PendingAcknowledgement,
            acknowledged_at_ms: None,
            summary: format!("Waiting for '{provider}' to acknowledge reasoning level '{level}'."),
        },
        None => ReasoningAckRecord {
            provider: provider.to_string(),
            account_id: account_id.map(str::to_string),
            turn_id: turn_id.to_string(),
            requested_level: None,
            acknowledged_level: None,
            status: ReasoningAckStatus::NotRequested,
            acknowledged_at_ms: None,
            summary: format!("Using '{provider}' default reasoning level."),
        },
    }
}

/// Apply a provider acknowledgement (e.g. from `DriverEvent::EffortApplied`)
/// and distinguish exact acknowledgement from provider override (OT-04.11).
pub fn apply_reasoning_acknowledgement(
    record: &mut ReasoningAckRecord,
    applied_level: &str,
    acknowledged_at_ms: i64,
) {
    let applied = applied_level.trim().to_string();
    record.acknowledged_level = Some(applied.clone());
    record.acknowledged_at_ms = Some(acknowledged_at_ms);

    match record.requested_level.as_deref() {
        Some(req) if req.eq_ignore_ascii_case(&applied) => {
            record.status = ReasoningAckStatus::Acknowledged;
            record.summary = format!(
                "Provider '{}' acknowledged requested reasoning level '{applied}'.",
                record.provider
            );
        }
        Some(req) => {
            record.status = ReasoningAckStatus::OverriddenByProvider;
            record.summary = format!(
                "Provider '{}' applied '{applied}' instead of requested reasoning level '{req}'.",
                record.provider
            );
        }
        None => {
            record.status = ReasoningAckStatus::Acknowledged;
            record.summary = format!(
                "Provider '{}' reported active reasoning level '{applied}'.",
                record.provider
            );
        }
    }
}

/// Mark a requested reasoning level as dropped (unsupported) or rejected
/// (OT-04.11).
pub fn mark_reasoning_unacknowledged(
    record: &mut ReasoningAckRecord,
    rejected: bool,
    reason: &str,
) {
    record.status = if rejected {
        ReasoningAckStatus::Rejected
    } else {
        ReasoningAckStatus::DroppedUnsupported
    };
    let req = record.requested_level.as_deref().unwrap_or("default");
    record.summary = if rejected {
        format!(
            "Provider '{}' rejected reasoning level '{req}': {reason}",
            record.provider
        )
    } else {
        format!(
            "Provider '{}' did not acknowledge reasoning level '{req}' ({reason}).",
            record.provider
        )
    };
}

// ---------------------------------------------------------------------------
// OT-04.14 — Compare provider tool availability before assigning a subagent
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SubagentToolRequirements {
    #[serde(default)]
    pub required_tools: Vec<String>,
    #[serde(default)]
    pub optional_tools: Vec<String>,
    #[serde(default)]
    pub requires_mcp: bool,
    #[serde(default)]
    pub requires_shell: bool,
    #[serde(default)]
    pub requires_file_edit: bool,
    #[serde(default)]
    pub requires_web: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderToolSurface {
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub label: String,
    pub available: bool,
    pub supports_mcp: bool,
    pub supports_shell: bool,
    pub supports_file_edit: bool,
    pub supports_web: bool,
    #[serde(default)]
    pub tools: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentToolCandidateReport {
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub label: String,
    pub available: bool,
    pub compatible: bool,
    pub missing_required: Vec<String>,
    pub missing_optional: Vec<String>,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentToolComparisonReport {
    pub candidates: Vec<SubagentToolCandidateReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended_account_id: Option<String>,
}

/// Compare candidate providers/accounts against a subagent's tool requirements
/// before assignment (OT-04.14).
pub fn compare_subagent_tool_availability(
    req: &SubagentToolRequirements,
    surfaces: &[ProviderToolSurface],
) -> SubagentToolComparisonReport {
    let mut reports: Vec<SubagentToolCandidateReport> = surfaces
        .iter()
        .map(|s| {
            let offered: BTreeSet<String> = s
                .tools
                .iter()
                .map(|t| t.trim().to_ascii_lowercase())
                .filter(|t| !t.is_empty())
                .collect();

            let mut missing_required = Vec::new();
            if req.requires_mcp && !s.supports_mcp {
                missing_required.push("mcp".into());
            }
            if req.requires_shell && !s.supports_shell {
                missing_required.push("shell".into());
            }
            if req.requires_file_edit && !s.supports_file_edit {
                missing_required.push("file_edit".into());
            }
            if req.requires_web && !s.supports_web {
                missing_required.push("web".into());
            }
            for tool in &req.required_tools {
                let norm = tool.trim().to_ascii_lowercase();
                if !norm.is_empty() && !offered.contains(&norm) {
                    missing_required.push(tool.trim().to_string());
                }
            }

            let mut missing_optional = Vec::new();
            for tool in &req.optional_tools {
                let norm = tool.trim().to_ascii_lowercase();
                if !norm.is_empty() && !offered.contains(&norm) {
                    missing_optional.push(tool.trim().to_string());
                }
            }

            let compatible = s.available && missing_required.is_empty();
            let summary = if !s.available {
                format!("{} ({}): provider unavailable.", s.label, s.provider)
            } else if compatible && missing_optional.is_empty() {
                format!(
                    "{} ({}): all required and optional tools available.",
                    s.label, s.provider
                )
            } else if compatible {
                format!(
                    "{} ({}): meets all required tools (missing optional: {}).",
                    s.label,
                    s.provider,
                    missing_optional.join(", ")
                )
            } else {
                format!(
                    "{} ({}): missing required tool(s): {}.",
                    s.label,
                    s.provider,
                    missing_required.join(", ")
                )
            };

            SubagentToolCandidateReport {
                provider: s.provider.clone(),
                account_id: s.account_id.clone(),
                label: s.label.clone(),
                available: s.available,
                compatible,
                missing_required,
                missing_optional,
                summary,
            }
        })
        .collect();

    reports.sort_by(|a, b| {
        b.compatible
            .cmp(&a.compatible)
            .then_with(|| b.available.cmp(&a.available))
            .then_with(|| a.missing_required.len().cmp(&b.missing_required.len()))
            .then_with(|| a.missing_optional.len().cmp(&b.missing_optional.len()))
            .then_with(|| a.label.cmp(&b.label))
    });

    let recommended = reports.iter().find(|r| r.compatible);
    SubagentToolComparisonReport {
        recommended_provider: recommended.map(|r| r.provider.clone()),
        recommended_account_id: recommended.and_then(|r| r.account_id.clone()),
        candidates: reports,
    }
}

// ---------------------------------------------------------------------------
// OT-04.23 — Compare time to first useful response across configured providers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResponseSampleOutcome {
    Useful,
    Error,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirstUsefulResponseSample {
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub ttfr_ms: u64,
    pub recorded_at_ms: i64,
    pub outcome: ResponseSampleOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfiguredProviderSlot {
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub label: String,
    pub available: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderLatencySummary {
    pub isolation_key: String,
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub label: String,
    pub available: bool,
    pub useful_sample_count: usize,
    pub error_sample_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub median_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p90_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_ms: Option<u64>,
}

fn slot_key(provider: &str, account_id: Option<&str>) -> String {
    match account_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) => format!("{provider}::{id}"),
        None => format!("{provider}::default"),
    }
}

fn percentile_sorted(sorted: &[u64], pct: usize) -> Option<u64> {
    if sorted.is_empty() {
        return None;
    }
    let idx = ((sorted.len().saturating_sub(1)) * pct) / 100;
    Some(sorted[idx])
}

/// Compare time to first useful response across configured providers/accounts
/// while keeping isolated accounts distinct and separating unavailable
/// providers (OT-04.23).
pub fn compare_time_to_first_useful_response(
    configured: &[ConfiguredProviderSlot],
    samples: &[FirstUsefulResponseSample],
) -> Vec<ProviderLatencySummary> {
    let mut grouped: BTreeMap<String, Vec<&FirstUsefulResponseSample>> = BTreeMap::new();
    for sample in samples {
        let key = slot_key(&sample.provider, sample.account_id.as_deref());
        grouped.entry(key).or_default().push(sample);
    }

    let mut out: Vec<ProviderLatencySummary> = configured
        .iter()
        .map(|slot| {
            let key = slot_key(&slot.provider, slot.account_id.as_deref());
            let slot_samples = grouped.get(&key).map(Vec::as_slice).unwrap_or(&[]);
            let mut useful: Vec<u64> = slot_samples
                .iter()
                .filter(|s| s.outcome == ResponseSampleOutcome::Useful)
                .map(|s| s.ttfr_ms)
                .collect();
            useful.sort_unstable();
            let error_sample_count = slot_samples
                .iter()
                .filter(|s| s.outcome == ResponseSampleOutcome::Error)
                .count();
            let last_ms = slot_samples
                .iter()
                .filter(|s| s.outcome == ResponseSampleOutcome::Useful)
                .max_by_key(|s| s.recorded_at_ms)
                .map(|s| s.ttfr_ms);

            ProviderLatencySummary {
                isolation_key: key,
                provider: slot.provider.clone(),
                account_id: slot.account_id.clone(),
                label: slot.label.clone(),
                available: slot.available,
                useful_sample_count: useful.len(),
                error_sample_count,
                median_ms: percentile_sorted(&useful, 50),
                p90_ms: percentile_sorted(&useful, 90),
                min_ms: useful.first().copied(),
                max_ms: useful.last().copied(),
                last_ms,
            }
        })
        .collect();

    out.sort_by(|a, b| {
        b.available
            .cmp(&a.available)
            .then_with(|| {
                a.median_ms
                    .unwrap_or(u64::MAX)
                    .cmp(&b.median_ms.unwrap_or(u64::MAX))
            })
            .then_with(|| a.isolation_key.cmp(&b.isolation_key))
    });
    out
}

// ---------------------------------------------------------------------------
// OT-04.26 — Apply supported model or effort changes in place after adapter ack
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InPlaceChangeRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_effort: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingInPlaceChange {
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_effort: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InPlaceSessionState {
    pub session_id: String,
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_thread_id: Option<String>,
    pub provider_available: bool,
    pub supports_live_model_switch: bool,
    pub supports_live_effort_switch: bool,
    pub supported_models: Vec<String>,
    pub supported_efforts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_effort: Option<String>,
    pub process_generation: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_change: Option<PendingInPlaceChange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "ack", rename_all = "snake_case")]
pub enum InPlaceAdapterAck {
    Accepted {
        request_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        applied_model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        applied_effort: Option<String>,
    },
    Rejected {
        request_id: String,
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum InPlaceChangeOutcome {
    StagedAwaitingAck {
        request_id: String,
        process_generation: u32,
    },
    AppliedInPlace {
        model: Option<String>,
        effort: Option<String>,
        process_generation: u32,
        native_thread_preserved: bool,
    },
    RolledBackAfterRejection {
        restored_model: Option<String>,
        restored_effort: Option<String>,
        reason: String,
    },
    RequiresRespawn {
        reason: String,
    },
    UnsupportedTarget {
        reason: String,
    },
    ProviderUnavailable {
        reason: String,
    },
    NoOp,
}

/// Stage a supported model or effort change for in-place execution WITHOUT
/// mutating `active_model` / `active_effort` or respawning the child process
/// until the adapter explicitly acknowledges it (OT-04.26).
pub fn request_in_place_change(
    state: &mut InPlaceSessionState,
    request_id: impl Into<String>,
    req: &InPlaceChangeRequest,
) -> InPlaceChangeOutcome {
    if !state.provider_available {
        return InPlaceChangeOutcome::ProviderUnavailable {
            reason: format!(
                "Provider '{}' is unavailable; cannot apply live model/effort change.",
                state.provider
            ),
        };
    }

    let wanted_model = req
        .target_model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let wanted_effort = req
        .target_effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let model_changes = wanted_model.is_some() && wanted_model != state.active_model;
    let effort_changes = wanted_effort.is_some() && wanted_effort != state.active_effort;
    if !model_changes && !effort_changes {
        return InPlaceChangeOutcome::NoOp;
    }

    if let Some(ref m) = wanted_model {
        if model_changes {
            if !state.supported_models.is_empty()
                && !state
                    .supported_models
                    .iter()
                    .any(|cand| cand.eq_ignore_ascii_case(m))
            {
                return InPlaceChangeOutcome::UnsupportedTarget {
                    reason: format!(
                        "Model '{m}' is not in this isolated account's supported catalog."
                    ),
                };
            }
            if !state.supports_live_model_switch {
                return InPlaceChangeOutcome::RequiresRespawn {
                    reason: format!(
                        "Adapter '{}' does not support live in-place model switching; respawn required.",
                        state.provider
                    ),
                };
            }
        }
    }

    if let Some(ref e) = wanted_effort {
        if effort_changes {
            if !state
                .supported_efforts
                .iter()
                .any(|cand| cand.eq_ignore_ascii_case(e))
            {
                return InPlaceChangeOutcome::UnsupportedTarget {
                    reason: format!(
                        "Effort '{e}' is not supported by '{}' (allowed: {}).",
                        state.provider,
                        state.supported_efforts.join(", ")
                    ),
                };
            }
            if !state.supports_live_effort_switch {
                return InPlaceChangeOutcome::RequiresRespawn {
                    reason: format!(
                        "Adapter '{}' does not support live in-place effort switching; respawn required.",
                        state.provider
                    ),
                };
            }
        }
    }

    let req_id = request_id.into();
    state.pending_change = Some(PendingInPlaceChange {
        request_id: req_id.clone(),
        previous_model: state.active_model.clone(),
        previous_effort: state.active_effort.clone(),
        requested_model: model_changes.then_some(wanted_model).flatten(),
        requested_effort: effort_changes.then_some(wanted_effort).flatten(),
    });

    InPlaceChangeOutcome::StagedAwaitingAck {
        request_id: req_id,
        process_generation: state.process_generation,
    }
}

/// Complete or roll back a staged in-place change once the running adapter
/// responds with an acknowledgement (OT-04.26).
pub fn apply_in_place_ack(
    state: &mut InPlaceSessionState,
    ack: InPlaceAdapterAck,
) -> InPlaceChangeOutcome {
    let Some(pending) = state.pending_change.take() else {
        return InPlaceChangeOutcome::NoOp;
    };

    match ack {
        InPlaceAdapterAck::Accepted {
            request_id,
            applied_model,
            applied_effort,
        } if request_id == pending.request_id => {
            if let Some(m) = applied_model.or(pending.requested_model) {
                state.active_model = Some(m);
            }
            if let Some(e) = applied_effort.or(pending.requested_effort) {
                state.active_effort = Some(e);
            }
            InPlaceChangeOutcome::AppliedInPlace {
                model: state.active_model.clone(),
                effort: state.active_effort.clone(),
                process_generation: state.process_generation,
                native_thread_preserved: state.native_thread_id.is_some(),
            }
        }
        InPlaceAdapterAck::Rejected { request_id, reason } if request_id == pending.request_id => {
            state.active_model = pending.previous_model.clone();
            state.active_effort = pending.previous_effort.clone();
            InPlaceChangeOutcome::RolledBackAfterRejection {
                restored_model: state.active_model.clone(),
                restored_effort: state.active_effort.clone(),
                reason,
            }
        }
        other => {
            // Stale ack for another request_id: keep pending staged.
            state.pending_change = Some(pending);
            let _ = other;
            InPlaceChangeOutcome::NoOp
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ot_04_09_effort_mapping_requires_explicit_confirmation() {
        let out = propose_effort_mapping(
            "xhigh",
            "claude",
            Some("acct-work"),
            Some("claude-sonnet-4"),
            &["low".into(), "medium".into(), "high".into()],
            true,
        );
        let EffortMappingOutcome::NeedsConfirmation(proposal) = out else {
            panic!("expected confirmation proposal");
        };
        assert_eq!(proposal.suggested_effort.as_deref(), Some("high"));
        assert_eq!(proposal.direction, EffortMappingDirection::Downgrade);
        assert!(proposal.requires_confirmation);
        assert!(proposal.confirmed_effort.is_none());

        let confirmed = confirm_effort_mapping(&proposal, "high").unwrap();
        assert_eq!(confirmed.confirmed_effort.as_deref(), Some("high"));
        assert!(!confirmed.requires_confirmation);

        // Unavailable third provider returns ProviderUnavailable.
        let unavail = propose_effort_mapping("high", "grok", None, None, &[], false);
        assert!(matches!(
            unavail,
            EffortMappingOutcome::ProviderUnavailable { .. }
        ));
    }

    #[test]
    fn ot_04_10_and_04_22_detect_removed_model_and_suggest_modality_equivalents() {
        let catalog = vec![
            CatalogModelDescriptor {
                provider: "claude".into(),
                account_id: Some("acct-work".into()),
                model_id: "claude-sonnet-4".into(),
                display_name: "Claude Sonnet 4".into(),
                modalities: vec![
                    ModelModality::Text,
                    ModelModality::Vision,
                    ModelModality::Code,
                    ModelModality::ToolCalling,
                ],
                context_window: 200_000,
                tier: ModelTier::Balanced,
                provider_available: true,
            },
            CatalogModelDescriptor {
                provider: "claude".into(),
                account_id: Some("acct-work".into()),
                model_id: "claude-text-lite".into(),
                display_name: "Claude Text Lite".into(),
                modalities: vec![ModelModality::Text, ModelModality::Code],
                context_window: 64_000,
                tier: ModelTier::Fast,
                provider_available: true,
            },
            CatalogModelDescriptor {
                provider: "claude".into(),
                account_id: Some("acct-personal".into()),
                model_id: "claude-3-5-sonnet-deprecated".into(),
                display_name: "Deprecated Sonnet".into(),
                modalities: vec![
                    ModelModality::Text,
                    ModelModality::Vision,
                    ModelModality::Code,
                ],
                context_window: 200_000,
                tier: ModelTier::Balanced,
                provider_available: true,
            },
        ];

        let binding = ScheduledModelBinding {
            job_id: "job-vision-audit".into(),
            provider: "claude".into(),
            account_id: Some("acct-work".into()),
            scheduled_model: "claude-3-5-sonnet-deprecated".into(),
            required_modalities: vec![ModelModality::Vision, ModelModality::Code],
            min_context_window: 100_000,
            preferred_tier: ModelTier::Balanced,
            scheduled_at_ms: 1_000,
        };

        let check = detect_removed_scheduled_model(&binding, Some(&catalog), true);
        assert_eq!(check.status, ScheduledModelStatus::ModelRemoved);
        assert!(!check.can_launch);
        assert_eq!(check.replacement_suggestions.len(), 1);
        assert_eq!(check.replacement_suggestions[0].model_id, "claude-sonnet-4");
        assert_eq!(
            check.replacement_suggestions[0].account_id.as_deref(),
            Some("acct-work")
        );
    }

    #[test]
    fn ot_04_11_reasoning_acknowledgement_distinguishes_ack_override_and_drop() {
        let mut r1 = record_reasoning_request("codex", Some("acct-work"), "t1", Some("high"));
        assert_eq!(r1.status, ReasoningAckStatus::PendingAcknowledgement);
        apply_reasoning_acknowledgement(&mut r1, "high", 5_000);
        assert_eq!(r1.status, ReasoningAckStatus::Acknowledged);

        let mut r2 = record_reasoning_request("codex", Some("acct-personal"), "t2", Some("xhigh"));
        apply_reasoning_acknowledgement(&mut r2, "high", 6_000);
        assert_eq!(r2.status, ReasoningAckStatus::OverriddenByProvider);

        let mut r3 = record_reasoning_request("pi", None, "t3", Some("high"));
        mark_reasoning_unacknowledged(&mut r3, false, "provider ignores effort");
        assert_eq!(r3.status, ReasoningAckStatus::DroppedUnsupported);
    }

    #[test]
    fn ot_04_14_and_04_23_subagent_tool_parity_and_ttfr_comparison() {
        let req = SubagentToolRequirements {
            required_tools: vec!["bash".into(), "edit".into()],
            optional_tools: vec!["web_search".into()],
            requires_mcp: true,
            requires_shell: true,
            requires_file_edit: true,
            requires_web: false,
        };
        let surfaces = vec![
            ProviderToolSurface {
                provider: "claude".into(),
                account_id: Some("acct-work".into()),
                label: "Claude Work".into(),
                available: true,
                supports_mcp: true,
                supports_shell: true,
                supports_file_edit: true,
                supports_web: true,
                tools: vec!["bash".into(), "edit".into(), "web_search".into()],
            },
            ProviderToolSurface {
                provider: "pi".into(),
                account_id: Some("acct-personal".into()),
                label: "Pi Personal".into(),
                available: true,
                supports_mcp: false,
                supports_shell: true,
                supports_file_edit: true,
                supports_web: false,
                tools: vec!["bash".into(), "edit".into()],
            },
            ProviderToolSurface {
                provider: "grok".into(),
                account_id: None,
                label: "Grok".into(),
                available: false,
                supports_mcp: true,
                supports_shell: true,
                supports_file_edit: true,
                supports_web: true,
                tools: vec!["bash".into(), "edit".into()],
            },
        ];
        let cmp = compare_subagent_tool_availability(&req, &surfaces);
        assert_eq!(cmp.recommended_provider.as_deref(), Some("claude"));
        assert_eq!(cmp.recommended_account_id.as_deref(), Some("acct-work"));
        assert!(cmp.candidates[0].compatible);
        assert!(!cmp.candidates[1].compatible);
        assert!(cmp.candidates[1].missing_required.contains(&"mcp".into()));

        // OT-04.23 TTFR
        let slots = vec![
            ConfiguredProviderSlot {
                provider: "claude".into(),
                account_id: Some("acct-work".into()),
                label: "Claude Work".into(),
                available: true,
            },
            ConfiguredProviderSlot {
                provider: "claude".into(),
                account_id: Some("acct-personal".into()),
                label: "Claude Personal".into(),
                available: true,
            },
            ConfiguredProviderSlot {
                provider: "grok".into(),
                account_id: None,
                label: "Grok".into(),
                available: false,
            },
        ];
        let samples = vec![
            FirstUsefulResponseSample {
                provider: "claude".into(),
                account_id: Some("acct-work".into()),
                model: Some("sonnet".into()),
                ttfr_ms: 1_200,
                recorded_at_ms: 100,
                outcome: ResponseSampleOutcome::Useful,
            },
            FirstUsefulResponseSample {
                provider: "claude".into(),
                account_id: Some("acct-personal".into()),
                model: Some("haiku".into()),
                ttfr_ms: 450,
                recorded_at_ms: 100,
                outcome: ResponseSampleOutcome::Useful,
            },
            FirstUsefulResponseSample {
                provider: "grok".into(),
                account_id: None,
                model: Some("grok-3".into()),
                ttfr_ms: 300,
                recorded_at_ms: 50,
                outcome: ResponseSampleOutcome::Useful,
            },
        ];
        let ttfr = compare_time_to_first_useful_response(&slots, &samples);
        assert_eq!(ttfr[0].account_id.as_deref(), Some("acct-personal"));
        assert_eq!(ttfr[0].median_ms, Some(450));
        assert_eq!(ttfr[1].account_id.as_deref(), Some("acct-work"));
        assert_eq!(ttfr[1].median_ms, Some(1_200));
        assert!(!ttfr[2].available);
    }

    #[test]
    fn ot_04_26_in_place_model_and_effort_change_applies_only_after_adapter_ack() {
        let mut st = InPlaceSessionState {
            session_id: "sess-work".into(),
            provider: "claude".into(),
            account_id: Some("acct-work".into()),
            native_thread_id: Some("native-work-42".into()),
            provider_available: true,
            supports_live_model_switch: true,
            supports_live_effort_switch: true,
            supported_models: vec!["claude-sonnet-4".into(), "claude-opus-4".into()],
            supported_efforts: vec!["low".into(), "medium".into(), "high".into()],
            active_model: Some("claude-sonnet-4".into()),
            active_effort: Some("medium".into()),
            process_generation: 1,
            pending_change: None,
        };

        let staged = request_in_place_change(
            &mut st,
            "req-1",
            &InPlaceChangeRequest {
                target_model: Some("claude-opus-4".into()),
                target_effort: Some("high".into()),
            },
        );
        assert_eq!(
            staged,
            InPlaceChangeOutcome::StagedAwaitingAck {
                request_id: "req-1".into(),
                process_generation: 1,
            }
        );
        // Not yet applied before adapter ack!
        assert_eq!(st.active_model.as_deref(), Some("claude-sonnet-4"));
        assert_eq!(st.active_effort.as_deref(), Some("medium"));

        // Adapter acknowledges -> committed in place without respawn!
        let applied = apply_in_place_ack(
            &mut st,
            InPlaceAdapterAck::Accepted {
                request_id: "req-1".into(),
                applied_model: Some("claude-opus-4".into()),
                applied_effort: Some("high".into()),
            },
        );
        assert_eq!(
            applied,
            InPlaceChangeOutcome::AppliedInPlace {
                model: Some("claude-opus-4".into()),
                effort: Some("high".into()),
                process_generation: 1,
                native_thread_preserved: true,
            }
        );
        assert_eq!(st.active_model.as_deref(), Some("claude-opus-4"));
        assert_eq!(st.active_effort.as_deref(), Some("high"));
        assert_eq!(st.process_generation, 1);
        assert_eq!(st.native_thread_id.as_deref(), Some("native-work-42"));

        // Rejection rolls back cleanly without disturbing active state.
        let _ = request_in_place_change(
            &mut st,
            "req-2",
            &InPlaceChangeRequest {
                target_model: Some("claude-sonnet-4".into()),
                target_effort: None,
            },
        );
        let rolled = apply_in_place_ack(
            &mut st,
            InPlaceAdapterAck::Rejected {
                request_id: "req-2".into(),
                reason: "quota exceeded for model switch".into(),
            },
        );
        assert!(matches!(
            rolled,
            InPlaceChangeOutcome::RolledBackAfterRejection { .. }
        ));
        assert_eq!(st.active_model.as_deref(), Some("claude-opus-4"));
    }
}
