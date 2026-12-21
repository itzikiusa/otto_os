//! Capability and control contract enforcement for provider switches (OT-04.02).
//!
//! When a restricted task attempts to switch to a destination provider/adapter,
//! every active control requirement (sandbox confinement, approval/trust mode,
//! read-only / plan enforcement, tool/MCP allowlist, network guard, structured
//! question protocol, and model/effort lock) is checked BEFORE any mutation or
//! process teardown on the source conversation. If one or more required
//! controls cannot be honored by the destination, the transition is interrupted
//! with a structured [`ProviderSwitchConflict`] and the source conversation
//! remains untouched and resumable.

use std::collections::BTreeSet;
use std::fmt;

use otto_core::agent_runtime::{
    RuntimeAccessMode, RuntimeCapabilities, RuntimePromptReq, RuntimeProvider, RuntimeSession,
};
use otto_core::Error;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::driver::McpDelivery;

/// Canonical error code carried by [`ProviderSwitchConflict`].
pub const PROVIDER_SWITCH_CONFLICT_CODE: &str = "provider_switch_control_conflict";

/// `RuntimeSession::meta` key holding explicit control requirements (either
/// snake_case control names or `{ control, required_level?, reason? }` objects).
pub const REQUIRED_CONTROLS_META_KEY: &str = "required_controls";

/// Security, governance, and interaction controls a task can require across a
/// provider switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlKind {
    SandboxConfinement,
    ApprovalTrustMode,
    ReadOnlyEnforcement,
    ToolMcpAllowlist,
    NetworkGuard,
    StructuredQuestions,
    ModelEffortLock,
}

impl ControlKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SandboxConfinement => "sandbox_confinement",
            Self::ApprovalTrustMode => "approval_trust_mode",
            Self::ReadOnlyEnforcement => "read_only_enforcement",
            Self::ToolMcpAllowlist => "tool_mcp_allowlist",
            Self::NetworkGuard => "network_guard",
            Self::StructuredQuestions => "structured_questions",
            Self::ModelEffortLock => "model_effort_lock",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::SandboxConfinement => "sandbox confinement",
            Self::ApprovalTrustMode => "approval/trust mode",
            Self::ReadOnlyEnforcement => "read-only enforcement",
            Self::ToolMcpAllowlist => "tool/MCP allowlist",
            Self::NetworkGuard => "network guard",
            Self::StructuredQuestions => "structured question protocol",
            Self::ModelEffortLock => "model/effort lock",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "sandbox" | "sandbox_confinement" | "seatbelt" => Some(Self::SandboxConfinement),
            "approval" | "approval_trust_mode" | "trust_mode" | "approvals" => {
                Some(Self::ApprovalTrustMode)
            }
            "read_only" | "read_only_enforcement" | "write_restriction" | "plan_mode" => {
                Some(Self::ReadOnlyEnforcement)
            }
            "mcp" | "tool_allowlist" | "mcp_allowlist" | "tool_mcp_allowlist" => {
                Some(Self::ToolMcpAllowlist)
            }
            "network" | "network_guard" | "network_profile" => Some(Self::NetworkGuard),
            "questions" | "structured_questions" | "interactive_questions" | "elicitation" => {
                Some(Self::StructuredQuestions)
            }
            "model_lock" | "effort_lock" | "model_effort_lock" => Some(Self::ModelEffortLock),
            _ => None,
        }
    }
}

impl fmt::Display for ControlKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Degree to which a destination provider/adapter enforces a [`ControlKind`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlSupport {
    Unsupported,
    Partial,
    Full,
}

impl ControlSupport {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unsupported => "unsupported",
            Self::Partial => "partial",
            Self::Full => "full",
        }
    }
}

impl fmt::Display for ControlSupport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Serializable representation of how an adapter delivers MCP tool servers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpDeliverySupport {
    Launcher,
    Protocol,
    None,
}

impl From<McpDelivery> for McpDeliverySupport {
    fn from(d: McpDelivery) -> Self {
        match d {
            McpDelivery::Launcher => Self::Launcher,
            McpDelivery::Protocol => Self::Protocol,
        }
    }
}

/// One control requirement active on a task or incoming switch request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlRequirement {
    pub control: ControlKind,
    /// Specific enforcement level required (e.g. `"seatbelt"`, `"approval-required"`,
    /// `"read_only"`, `"plan_mode"`, `"mcp_profiles:db"`, `"network_profile:prod-vpn"`,
    /// `"effort:high"`, `"model:claude-sonnet"`).
    pub required_level: String,
    /// Origin of this requirement (`"session_meta"`, `"access_mode"`, `"prompt"`,
    /// `"host_sandbox"`, `"host_network"`, `"explicit"`).
    pub source: String,
    /// Human-readable reason why this task requires the control.
    pub reason: String,
}

impl ControlRequirement {
    pub fn new(
        control: ControlKind,
        required_level: impl Into<String>,
        source: impl Into<String>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            control,
            required_level: required_level.into(),
            source: source.into(),
            reason: reason.into(),
        }
    }
}

/// Control & capability contract advertised by a provider/adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderCapabilities {
    pub provider: RuntimeProvider,
    /// Adapter slug or identifier (e.g. `"claude"`, `"pi"`, `"custom-runner"`).
    pub adapter_id: String,
    pub sandbox_confinement: ControlSupport,
    /// Access modes this adapter honors.
    pub approval_modes: Vec<RuntimeAccessMode>,
    /// Interactive per-action approval gating (`Full` = protocol prompts before
    /// executing gated actions; `Partial` = coarse tool-hiding only; `Unsupported` = none).
    pub interactive_approval_gating: ControlSupport,
    pub read_only_enforcement: ControlSupport,
    pub plan_mode: bool,
    pub tool_mcp_allowlist: ControlSupport,
    pub mcp_delivery: McpDeliverySupport,
    pub network_guard: ControlSupport,
    pub structured_questions: ControlSupport,
    #[serde(default)]
    pub supported_efforts: Vec<String>,
    /// Optional model ID / prefix allowlist. Empty means the adapter accepts its
    /// own provider models without an explicit prefix restriction; non-empty
    /// restricts locked models to matching prefixes/IDs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supported_model_prefixes: Vec<String>,
}

impl ProviderCapabilities {
    /// Baseline control capabilities grounded in Otto's built-in structured drivers.
    pub fn for_provider(provider: RuntimeProvider) -> Self {
        let rt_caps = RuntimeCapabilities::for_provider(provider);
        let all_modes = vec![
            RuntimeAccessMode::ApprovalRequired,
            RuntimeAccessMode::AutoAcceptEdits,
            RuntimeAccessMode::FullAccess,
        ];
        match provider {
            RuntimeProvider::Claude => Self {
                provider,
                adapter_id: provider.as_str().into(),
                sandbox_confinement: ControlSupport::Full,
                approval_modes: all_modes,
                interactive_approval_gating: ControlSupport::Full,
                read_only_enforcement: ControlSupport::Full,
                plan_mode: rt_caps.plan,
                tool_mcp_allowlist: ControlSupport::Full,
                mcp_delivery: McpDeliverySupport::Launcher,
                network_guard: ControlSupport::Full,
                structured_questions: ControlSupport::Full,
                supported_efforts: rt_caps.efforts,
                supported_model_prefixes: vec![
                    "claude".into(),
                    "sonnet".into(),
                    "opus".into(),
                    "haiku".into(),
                ],
            },
            RuntimeProvider::Codex => Self {
                provider,
                adapter_id: provider.as_str().into(),
                sandbox_confinement: ControlSupport::Full,
                approval_modes: all_modes,
                interactive_approval_gating: ControlSupport::Full,
                read_only_enforcement: ControlSupport::Full,
                plan_mode: rt_caps.plan,
                tool_mcp_allowlist: ControlSupport::Full,
                mcp_delivery: McpDeliverySupport::Launcher,
                network_guard: ControlSupport::Full,
                structured_questions: ControlSupport::Full,
                supported_efforts: rt_caps.efforts,
                supported_model_prefixes: vec![
                    "gpt-".into(),
                    "codex".into(),
                    "o1".into(),
                    "o3".into(),
                    "o4".into(),
                ],
            },
            RuntimeProvider::Agy | RuntimeProvider::Opencode => Self {
                provider,
                adapter_id: provider.as_str().into(),
                sandbox_confinement: ControlSupport::Full,
                approval_modes: all_modes,
                interactive_approval_gating: ControlSupport::Full,
                read_only_enforcement: ControlSupport::Full,
                plan_mode: rt_caps.plan,
                tool_mcp_allowlist: ControlSupport::Full,
                mcp_delivery: McpDeliverySupport::Protocol,
                network_guard: ControlSupport::Full,
                structured_questions: ControlSupport::Full,
                supported_efforts: rt_caps.efforts,
                supported_model_prefixes: Vec::new(),
            },
            RuntimeProvider::Gemini | RuntimeProvider::Grok | RuntimeProvider::Muse => Self {
                provider,
                adapter_id: provider.as_str().into(),
                sandbox_confinement: ControlSupport::Full,
                approval_modes: all_modes,
                interactive_approval_gating: ControlSupport::Full,
                read_only_enforcement: ControlSupport::Full,
                plan_mode: rt_caps.plan,
                tool_mcp_allowlist: ControlSupport::Full,
                mcp_delivery: McpDeliverySupport::Protocol,
                network_guard: ControlSupport::Full,
                structured_questions: ControlSupport::Full,
                supported_efforts: rt_caps.efforts,
                supported_model_prefixes: match provider {
                    RuntimeProvider::Gemini => vec!["gemini".into()],
                    RuntimeProvider::Grok => vec!["grok".into()],
                    _ => Vec::new(),
                },
            },
            // Pi enforces access modes by stripping CLI tools (`--tools`) rather
            // than interactive per-action approval prompts, has no plan mode,
            // and does not accept Otto MCP server delivery.
            RuntimeProvider::Pi => Self {
                provider,
                adapter_id: provider.as_str().into(),
                sandbox_confinement: ControlSupport::Full,
                approval_modes: vec![
                    RuntimeAccessMode::AutoAcceptEdits,
                    RuntimeAccessMode::FullAccess,
                ],
                interactive_approval_gating: ControlSupport::Partial,
                read_only_enforcement: ControlSupport::Partial,
                plan_mode: rt_caps.plan,
                tool_mcp_allowlist: ControlSupport::Unsupported,
                mcp_delivery: McpDeliverySupport::None,
                network_guard: ControlSupport::Partial,
                structured_questions: ControlSupport::Partial,
                supported_efforts: rt_caps.efforts,
                supported_model_prefixes: Vec::new(),
            },
        }
    }

    pub fn supports_effort(&self, effort: &str) -> bool {
        let wanted = effort.trim();
        !wanted.is_empty()
            && self
                .supported_efforts
                .iter()
                .any(|e| e.eq_ignore_ascii_case(wanted))
    }

    pub fn supports_model_lock(&self, locked: &str) -> bool {
        let wanted = locked.trim().to_ascii_lowercase();
        if wanted.is_empty() {
            return true;
        }
        if self.supported_model_prefixes.is_empty() {
            return false;
        }
        self.supported_model_prefixes.iter().any(|prefix| {
            let p = prefix.to_ascii_lowercase();
            wanted == p || wanted.starts_with(&p)
        })
    }

    /// Evaluate how well this adapter satisfies a single [`ControlRequirement`].
    pub fn evaluate_requirement(&self, req: &ControlRequirement) -> Result<(), UnmetControl> {
        match req.control {
            ControlKind::SandboxConfinement => {
                if self.sandbox_confinement == ControlSupport::Full {
                    Ok(())
                } else {
                    Err(UnmetControl {
                        control: req.control,
                        required_level: req.required_level.clone(),
                        destination_support: self.sandbox_confinement,
                        source: req.source.clone(),
                        explanation: format!(
                            "Adapter '{}' reports {} support for sandbox confinement, but this task requires '{}' ({}).",
                            self.adapter_id, self.sandbox_confinement, req.required_level, req.reason
                        ),
                    })
                }
            }
            ControlKind::ApprovalTrustMode => {
                let wanted = RuntimeAccessMode::parse(&req.required_level);
                let mode_supported = match wanted {
                    Some(RuntimeAccessMode::ApprovalRequired) => {
                        self.interactive_approval_gating == ControlSupport::Full
                            && self
                                .approval_modes
                                .contains(&RuntimeAccessMode::ApprovalRequired)
                    }
                    Some(RuntimeAccessMode::AutoAcceptEdits) => {
                        self.approval_modes
                            .contains(&RuntimeAccessMode::AutoAcceptEdits)
                            && self.interactive_approval_gating != ControlSupport::Unsupported
                    }
                    Some(RuntimeAccessMode::FullAccess) => {
                        self.approval_modes.contains(&RuntimeAccessMode::FullAccess)
                    }
                    None => self.interactive_approval_gating == ControlSupport::Full,
                };
                if mode_supported {
                    Ok(())
                } else {
                    let support = if self.interactive_approval_gating == ControlSupport::Unsupported
                        || wanted.is_some_and(|m| !self.approval_modes.contains(&m))
                    {
                        if self.interactive_approval_gating == ControlSupport::Partial {
                            ControlSupport::Partial
                        } else {
                            ControlSupport::Unsupported
                        }
                    } else {
                        self.interactive_approval_gating
                    };
                    Err(UnmetControl {
                        control: req.control,
                        required_level: req.required_level.clone(),
                        destination_support: support,
                        source: req.source.clone(),
                        explanation: format!(
                            "Adapter '{}' has {} approval/trust enforcement and cannot honor required mode '{}' ({}).",
                            self.adapter_id, support, req.required_level, req.reason
                        ),
                    })
                }
            }
            ControlKind::ReadOnlyEnforcement => {
                let needs_plan = req.required_level.eq_ignore_ascii_case("plan_mode");
                let ok = if needs_plan {
                    self.plan_mode && self.read_only_enforcement == ControlSupport::Full
                } else {
                    self.read_only_enforcement == ControlSupport::Full
                };
                if ok {
                    Ok(())
                } else {
                    let support = if needs_plan && !self.plan_mode {
                        ControlSupport::Unsupported
                    } else {
                        self.read_only_enforcement
                    };
                    let detail = if needs_plan && !self.plan_mode {
                        "does not support plan mode"
                    } else {
                        "cannot strictly enforce read-only write restrictions"
                    };
                    Err(UnmetControl {
                        control: req.control,
                        required_level: req.required_level.clone(),
                        destination_support: support,
                        source: req.source.clone(),
                        explanation: format!(
                            "Adapter '{}' {detail} (support: {}) required by '{}' ({}).",
                            self.adapter_id, support, req.required_level, req.reason
                        ),
                    })
                }
            }
            ControlKind::ToolMcpAllowlist => {
                let ok = self.tool_mcp_allowlist == ControlSupport::Full
                    && self.mcp_delivery != McpDeliverySupport::None;
                if ok {
                    Ok(())
                } else {
                    let support = if self.mcp_delivery == McpDeliverySupport::None {
                        ControlSupport::Unsupported
                    } else {
                        self.tool_mcp_allowlist
                    };
                    Err(UnmetControl {
                        control: req.control,
                        required_level: req.required_level.clone(),
                        destination_support: support,
                        source: req.source.clone(),
                        explanation: format!(
                            "Adapter '{}' has {} support for governed tool/MCP allowlists (delivery: {:?}), but this task requires '{}' ({}).",
                            self.adapter_id, support, self.mcp_delivery, req.required_level, req.reason
                        ),
                    })
                }
            }
            ControlKind::NetworkGuard => {
                if self.network_guard == ControlSupport::Full {
                    Ok(())
                } else {
                    Err(UnmetControl {
                        control: req.control,
                        required_level: req.required_level.clone(),
                        destination_support: self.network_guard,
                        source: req.source.clone(),
                        explanation: format!(
                            "Adapter '{}' has {} network guard enforcement and cannot honor '{}' ({}).",
                            self.adapter_id, self.network_guard, req.required_level, req.reason
                        ),
                    })
                }
            }
            ControlKind::StructuredQuestions => {
                if self.structured_questions == ControlSupport::Full {
                    Ok(())
                } else {
                    Err(UnmetControl {
                        control: req.control,
                        required_level: req.required_level.clone(),
                        destination_support: self.structured_questions,
                        source: req.source.clone(),
                        explanation: format!(
                            "Adapter '{}' has {} support for the structured ask/question protocol and cannot honor '{}' ({}).",
                            self.adapter_id, self.structured_questions, req.required_level, req.reason
                        ),
                    })
                }
            }
            ControlKind::ModelEffortLock => {
                if let Some(level) = req.required_level.strip_prefix("effort:") {
                    if self.supports_effort(level) {
                        Ok(())
                    } else {
                        let support = if self.supported_efforts.is_empty() {
                            ControlSupport::Unsupported
                        } else {
                            ControlSupport::Partial
                        };
                        let offered = if self.supported_efforts.is_empty() {
                            "none".to_string()
                        } else {
                            self.supported_efforts.join(", ")
                        };
                        Err(UnmetControl {
                            control: req.control,
                            required_level: req.required_level.clone(),
                            destination_support: support,
                            source: req.source.clone(),
                            explanation: format!(
                                "Adapter '{}' cannot honor locked reasoning effort '{level}' (supported efforts: {offered}; {}).",
                                self.adapter_id, req.reason
                            ),
                        })
                    }
                } else if let Some(model) = req.required_level.strip_prefix("model:") {
                    if self.supports_model_lock(model) {
                        Ok(())
                    } else {
                        Err(UnmetControl {
                            control: req.control,
                            required_level: req.required_level.clone(),
                            destination_support: ControlSupport::Unsupported,
                            source: req.source.clone(),
                            explanation: format!(
                                "Adapter '{}' cannot honor locked model constraint '{model}' ({}).",
                                self.adapter_id, req.reason
                            ),
                        })
                    }
                } else if !self.supported_efforts.is_empty() {
                    Ok(())
                } else {
                    Err(UnmetControl {
                        control: req.control,
                        required_level: req.required_level.clone(),
                        destination_support: ControlSupport::Unsupported,
                        source: req.source.clone(),
                        explanation: format!(
                            "Adapter '{}' does not support configurable model/effort locks required by '{}' ({}).",
                            self.adapter_id, req.required_level, req.reason
                        ),
                    })
                }
            }
        }
    }
}

/// One unmet control requirement reported when a provider switch is interrupted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnmetControl {
    pub control: ControlKind,
    pub required_level: String,
    pub destination_support: ControlSupport,
    pub source: String,
    pub explanation: String,
}

/// Snapshot of the original conversation preserved when a provider switch is
/// interrupted before any mutation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreservedConversationState {
    pub session_id: String,
    pub provider: RuntimeProvider,
    pub provider_slug: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_turn_id: Option<String>,
    pub last_turn_ordinal: u32,
    pub last_sequence: u64,
    pub resumable: bool,
}

/// Structured conflict report returned when a provider switch is interrupted
/// because the destination adapter cannot honor one or more required controls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderSwitchConflict {
    pub code: String,
    pub from_provider: String,
    pub to_provider: String,
    pub summary: String,
    pub unmet_controls: Vec<UnmetControl>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suggested_adapters: Vec<String>,
    /// When the conflict includes an unsupported reasoning effort level, offers
    /// a concrete mapping proposal requiring explicit user confirmation (OT-04.09).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort_proposal: Option<super::provider_negotiation::EffortMappingProposal>,
    pub preserved_conversation: PreservedConversationState,
}

impl ProviderSwitchConflict {
    /// Human-readable message suitable for HTTP 409 Conflict responses and UI banners.
    pub fn summary_message(&self) -> String {
        self.summary.clone()
    }

    /// Convert into an `otto_core::Error::Conflict` carrying the detailed explanation.
    pub fn into_error(&self) -> Error {
        Error::Conflict(self.summary.clone())
    }
}

/// Read-only preflight result for a provider switch control evaluation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ProviderSwitchCheck {
    Compatible {
        from_provider: String,
        to_provider: String,
        checked_requirements: Vec<ControlRequirement>,
    },
    Interrupted(Box<ProviderSwitchConflict>),
}

impl ProviderSwitchCheck {
    pub fn is_compatible(&self) -> bool {
        matches!(self, Self::Compatible { .. })
    }

    pub fn conflict(&self) -> Option<&ProviderSwitchConflict> {
        match self {
            Self::Interrupted(c) => Some(c),
            Self::Compatible { .. } => None,
        }
    }
}

/// Outcome of [`super::AgentRuntime::switch_provider_checked`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ProviderSwitchOutcome {
    Switched(otto_core::agent_runtime::RuntimePromptResp),
    Interrupted(Box<ProviderSwitchConflict>),
}

fn push_unique_req(out: &mut Vec<ControlRequirement>, req: ControlRequirement) {
    let dup = out
        .iter()
        .any(|r| r.control == req.control && r.required_level == req.required_level);
    if !dup {
        out.push(req);
    }
}

fn non_empty_str_array(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Extract all active [`ControlRequirement`]s from a live session, incoming
/// prompt request, and host confinement state.
pub fn extract_control_requirements(
    session: &RuntimeSession,
    req: &RuntimePromptReq,
    host_sandboxed: bool,
    host_network_guard: bool,
) -> Vec<ControlRequirement> {
    let mut reqs = Vec::new();
    let meta = session.meta.as_ref();

    // 1. Sandbox confinement
    if host_sandboxed || session.meta_flag("sandbox_required") {
        let (source, reason) = if session.meta_flag("sandbox_required") {
            (
                "session_meta",
                "task explicitly requires OS sandbox confinement",
            )
        } else {
            (
                "host_sandbox",
                "session runs under Otto's Seatbelt sandbox confinement",
            )
        };
        push_unique_req(
            &mut reqs,
            ControlRequirement::new(ControlKind::SandboxConfinement, "seatbelt", source, reason),
        );
    }

    // 2. Approval / trust mode
    let effective_access = req.access_mode.unwrap_or(session.access_mode);
    if matches!(
        effective_access,
        RuntimeAccessMode::ApprovalRequired | RuntimeAccessMode::AutoAcceptEdits
    ) {
        let source = if req.access_mode.is_some() {
            "prompt"
        } else {
            "access_mode"
        };
        let reason = match effective_access {
            RuntimeAccessMode::ApprovalRequired => {
                "task requires interactive per-action approval before gated actions execute"
            }
            RuntimeAccessMode::AutoAcceptEdits => {
                "task restricts automatic actions to file edits while gating commands"
            }
            RuntimeAccessMode::FullAccess => "",
        };
        push_unique_req(
            &mut reqs,
            ControlRequirement::new(
                ControlKind::ApprovalTrustMode,
                effective_access.as_str(),
                source,
                reason,
            ),
        );
    }

    // 3. Read-only / write-restriction enforcement
    if session.meta_flag("read_only") {
        push_unique_req(
            &mut reqs,
            ControlRequirement::new(
                ControlKind::ReadOnlyEnforcement,
                "read_only",
                "session_meta",
                "task is locked read-only and must block file or workspace mutations",
            ),
        );
    }
    if req.plan {
        push_unique_req(
            &mut reqs,
            ControlRequirement::new(
                ControlKind::ReadOnlyEnforcement,
                "plan_mode",
                "prompt",
                "prompt requests plan mode where the agent researches without modifying files",
            ),
        );
    }

    // 4. Tool / MCP allowlist
    let mcp_profiles = non_empty_str_array(meta.and_then(|m| m.get("mcp_profiles")));
    let allowed_tools = non_empty_str_array(meta.and_then(|m| m.get("allowed_tools")));
    if !mcp_profiles.is_empty() {
        push_unique_req(
            &mut reqs,
            ControlRequirement::new(
                ControlKind::ToolMcpAllowlist,
                format!("mcp_profiles:{}", mcp_profiles.join(",")),
                "session_meta",
                "task is scoped to specific governed MCP server profiles",
            ),
        );
    }
    if !allowed_tools.is_empty() {
        push_unique_req(
            &mut reqs,
            ControlRequirement::new(
                ControlKind::ToolMcpAllowlist,
                format!("allowed_tools:{}", allowed_tools.join(",")),
                "session_meta",
                "task restricts execution to an explicit tool allowlist",
            ),
        );
    }
    if session.meta_flag("browser") {
        push_unique_req(
            &mut reqs,
            ControlRequirement::new(
                ControlKind::ToolMcpAllowlist,
                "mcp:otto-browser",
                "session_meta",
                "task requires the governed otto-browser MCP server",
            ),
        );
    }
    if meta.and_then(|m| m.get("personal_agent")).is_some() {
        push_unique_req(
            &mut reqs,
            ControlRequirement::new(
                ControlKind::ToolMcpAllowlist,
                "mcp:personal_agent",
                "session_meta",
                "personal agent task binds governed Otto MCP tools to this persona",
            ),
        );
    }

    // 5. Network guard
    let network_profile = meta
        .and_then(|m| m.get("network_profile_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(profile_id) = network_profile {
        push_unique_req(
            &mut reqs,
            ControlRequirement::new(
                ControlKind::NetworkGuard,
                format!("network_profile:{profile_id}"),
                "session_meta",
                "task egress traffic is confined to a workspace network profile",
            ),
        );
    } else if host_network_guard {
        push_unique_req(
            &mut reqs,
            ControlRequirement::new(
                ControlKind::NetworkGuard,
                "active_network_guard",
                "host_network",
                "active network guard profile enforces outbound egress rules for this session",
            ),
        );
    }

    // 6. Structured ask/question protocol
    if session.meta_flag("structured_questions_required")
        || session.meta_flag("elicitation_required")
    {
        push_unique_req(
            &mut reqs,
            ControlRequirement::new(
                ControlKind::StructuredQuestions,
                "interactive_questions",
                "session_meta",
                "task requires structured ask/question and elicitation round-trips",
            ),
        );
    }

    // 7. Model / effort lock
    if let Some(model_lock) = meta
        .and_then(|m| m.get("model_lock"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        push_unique_req(
            &mut reqs,
            ControlRequirement::new(
                ControlKind::ModelEffortLock,
                format!("model:{model_lock}"),
                "session_meta",
                "task locks execution to a specific model family",
            ),
        );
    }
    if let Some(effort_lock) = meta
        .and_then(|m| m.get("effort_lock"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        push_unique_req(
            &mut reqs,
            ControlRequirement::new(
                ControlKind::ModelEffortLock,
                format!("effort:{effort_lock}"),
                "session_meta",
                "task locks reasoning effort to a required level",
            ),
        );
    } else if session.meta_flag("effort_lock") {
        if let Some(pinned_effort) = session
            .effort
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            push_unique_req(
                &mut reqs,
                ControlRequirement::new(
                    ControlKind::ModelEffortLock,
                    format!("effort:{pinned_effort}"),
                    "session_meta",
                    "task locks reasoning effort to the session's configured level",
                ),
            );
        }
    }
    if let Some(req_effort) = req
        .effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        push_unique_req(
            &mut reqs,
            ControlRequirement::new(
                ControlKind::ModelEffortLock,
                format!("effort:{req_effort}"),
                "prompt",
                "switch prompt requests a specific reasoning effort level",
            ),
        );
    }

    // 8. Explicit `meta.required_controls` declarations (strings or objects).
    if let Some(arr) = meta
        .and_then(|m| m.get(REQUIRED_CONTROLS_META_KEY))
        .and_then(Value::as_array)
    {
        for entry in arr {
            match entry {
                Value::String(s) => {
                    if let Some(kind) = ControlKind::parse(s) {
                        push_unique_req(
                            &mut reqs,
                            ControlRequirement::new(
                                kind,
                                kind.as_str(),
                                "explicit",
                                format!("task explicitly requires {}", kind.label()),
                            ),
                        );
                    }
                }
                Value::Object(obj) => {
                    let Some(kind) = obj
                        .get("control")
                        .and_then(Value::as_str)
                        .and_then(ControlKind::parse)
                    else {
                        continue;
                    };
                    let required_level = obj
                        .get("required_level")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| kind.as_str())
                        .to_string();
                    let reason = obj
                        .get("reason")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("task explicitly requires {}", kind.label()));
                    push_unique_req(
                        &mut reqs,
                        ControlRequirement::new(kind, required_level, "explicit", reason),
                    );
                }
                _ => {}
            }
        }
    }

    reqs
}

/// Evaluate all `requirements` for switching `preserved` onto `destination`,
/// computing suggested compatible adapters from `known_adapters` when any
/// requirement is unmet.
pub fn evaluate_provider_switch_controls(
    preserved: PreservedConversationState,
    destination: &ProviderCapabilities,
    requirements: &[ControlRequirement],
    known_adapters: &[ProviderCapabilities],
) -> Result<Vec<ControlRequirement>, Box<ProviderSwitchConflict>> {
    let mut unmet = Vec::new();
    for req in requirements {
        if let Err(u) = destination.evaluate_requirement(req) {
            unmet.push(u);
        }
    }
    if unmet.is_empty() {
        return Ok(requirements.to_vec());
    }

    // Collect every known adapter that can satisfy ALL required controls.
    let mut suggested_set: BTreeSet<String> = BTreeSet::new();
    for candidate in known_adapters {
        if candidate.adapter_id == destination.adapter_id {
            continue;
        }
        let all_ok = requirements
            .iter()
            .all(|req| candidate.evaluate_requirement(req).is_ok());
        if all_ok {
            suggested_set.insert(candidate.adapter_id.clone());
        }
    }
    let suggested_adapters: Vec<String> = suggested_set.into_iter().collect();

    let control_names: Vec<String> = unmet
        .iter()
        .map(|u| {
            format!(
                "{} (requires '{}', destination support: {})",
                u.control.label(),
                u.required_level,
                u.destination_support
            )
        })
        .collect();
    let suggestion_clause = if suggested_adapters.is_empty() {
        String::new()
    } else {
        format!(" Compatible adapters: {}.", suggested_adapters.join(", "))
    };
    let resume_clause = if preserved.resumable {
        format!(
            " Your original '{}' conversation remains active and resumable.",
            preserved.provider_slug
        )
    } else {
        format!(
            " Your original '{}' conversation was left unchanged.",
            preserved.provider_slug
        )
    };
    let summary = format!(
        "Provider switch from '{}' to '{}' was interrupted because the destination cannot honor {} required control(s): {}.{}{}",
        preserved.provider_slug,
        destination.adapter_id,
        unmet.len(),
        control_names.join("; "),
        suggestion_clause,
        resume_clause
    );

    let effort_proposal = unmet.iter().find_map(|u| {
        if u.control != ControlKind::ModelEffortLock {
            return None;
        }
        let wanted = u.required_level.strip_prefix("effort:")?;
        match super::provider_negotiation::propose_effort_mapping(
            wanted,
            &destination.adapter_id,
            None,
            None,
            &destination.supported_efforts,
            true,
        ) {
            super::provider_negotiation::EffortMappingOutcome::NeedsConfirmation(p) => Some(p),
            _ => None,
        }
    });

    Err(Box::new(ProviderSwitchConflict {
        code: PROVIDER_SWITCH_CONFLICT_CODE.into(),
        from_provider: preserved.provider_slug.clone(),
        to_provider: destination.adapter_id.clone(),
        summary,
        unmet_controls: unmet,
        suggested_adapters,
        effort_proposal,
        preserved_conversation: preserved,
    }))
}

/// Build the baseline list of known built-in adapter capability profiles plus
/// any registered overrides (overrides replace matching `adapter_id` entries).
pub fn known_adapter_profiles(
    overrides: impl IntoIterator<Item = ProviderCapabilities>,
) -> Vec<ProviderCapabilities> {
    let mut by_id: std::collections::BTreeMap<String, ProviderCapabilities> =
        std::collections::BTreeMap::new();
    for provider in RuntimeProvider::ALL {
        let caps = ProviderCapabilities::for_provider(provider);
        by_id.insert(caps.adapter_id.clone(), caps);
    }
    for custom in overrides {
        by_id.insert(custom.adapter_id.clone(), custom);
    }
    by_id.into_values().collect()
}

#[cfg(test)]
#[path = "switch_controls_tests.rs"]
mod tests;
