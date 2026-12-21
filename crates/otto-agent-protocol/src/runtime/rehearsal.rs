//! Provider CLI upgrade rehearsal and adapter activation gate (OT-04.03).
//!
//! Before an upgraded CLI adapter is activated, stored
//! [`ProviderInteractionFixture`]s (covering handshake/init, streaming turn
//! deltas, tool-call approvals, interactive questions, cancellation, and
//! error/usage framing) are replayed deterministically against a fresh instance
//! of the candidate [`StructuredDriver`].
//!
//! If any required fixture fails — such as an incompatible question response
//! with a missing/malformed prompt ID, unsupported option schema, unexpected
//! wire shape, or dropped required control field — [`AdapterActivationGate`]
//! refuses activation, keeps the previously working adapter active and
//! available, and returns a structured [`RehearsalReport`] identifying the
//! exact failed fixture(s), failed [`CapabilityId`]s, expected vs observed
//! contract mismatches, and retained active version.

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::sync::{Arc, RwLock};

use chrono::{DateTime, Utc};
use otto_core::agent_runtime::{
    ApprovalDecision, QuestionAnswer, QuestionDismissAction, RuntimeAccessMode, RuntimePromptReq,
    RuntimeProvider, TurnItemKind, TurnTerminalStatus,
};
use otto_core::new_id;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::driver::{DriverEvent, DriverFactory, LaunchContext, McpServerDef, StructuredDriver};
use crate::questions::{acp_form, mcp_elicitation, native_questions, URL_QUESTION};
use crate::runtime::switch_controls::ProviderCapabilities;

fn default_true() -> bool {
    true
}

/// Protocol interaction capability verified during CLI upgrade rehearsal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityId {
    HandshakeInit,
    StreamingTurnDelta,
    ToolCallApproval,
    InteractiveQuestions,
    Cancellation,
    ErrorUsageFraming,
}

impl CapabilityId {
    pub const ALL: [Self; 6] = [
        Self::HandshakeInit,
        Self::StreamingTurnDelta,
        Self::ToolCallApproval,
        Self::InteractiveQuestions,
        Self::Cancellation,
        Self::ErrorUsageFraming,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::HandshakeInit => "handshake_init",
            Self::StreamingTurnDelta => "streaming_turn_delta",
            Self::ToolCallApproval => "tool_call_approval",
            Self::InteractiveQuestions => "interactive_questions",
            Self::Cancellation => "cancellation",
            Self::ErrorUsageFraming => "error_usage_framing",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::HandshakeInit => "handshake/init",
            Self::StreamingTurnDelta => "streaming turn delta",
            Self::ToolCallApproval => "tool call approval",
            Self::InteractiveQuestions => "interactive questions",
            Self::Cancellation => "cancellation",
            Self::ErrorUsageFraming => "error/usage framing",
        }
    }
}

impl fmt::Display for CapabilityId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Serializable launch context stored inside a [`ProviderInteractionFixture`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixtureLaunch {
    pub session_id: String,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<String>,
    #[serde(default)]
    pub sandboxed: bool,
    #[serde(default)]
    pub access_mode: RuntimeAccessMode,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_servers: Vec<McpServerDef>,
}

impl Default for FixtureLaunch {
    fn default() -> Self {
        Self {
            session_id: "rehearsal-session".into(),
            cwd: "/workspace".into(),
            model: None,
            resume: None,
            sandboxed: false,
            access_mode: RuntimeAccessMode::ApprovalRequired,
            mcp_servers: Vec::new(),
        }
    }
}

impl From<&FixtureLaunch> for LaunchContext {
    fn from(f: &FixtureLaunch) -> Self {
        Self {
            session_id: f.session_id.clone(),
            cwd: f.cwd.clone(),
            model: f.model.clone(),
            resume: f.resume.clone(),
            sandboxed: f.sandboxed,
            access_mode: f.access_mode,
            mcp_servers: f.mcp_servers.clone(),
        }
    }
}

/// Expected field (and optional exact value) inside an outbound JSON wire frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonFieldExpectation {
    /// Dot-separated object path (e.g. `"response.request_id"` or `"result.action"`).
    pub path: String,
    /// If `Some`, the field must equal this value; if `None`, it must exist and be non-null.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equals: Option<Value>,
}

impl JsonFieldExpectation {
    pub fn present(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            equals: None,
        }
    }

    pub fn equals(path: impl Into<String>, value: Value) -> Self {
        Self {
            path: path.into(),
            equals: Some(value),
        }
    }
}

/// Wire format expected when validating an interactive question prompt or answer payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestionWireFormat {
    #[default]
    Auto,
    ClaudeAskUserQuestion,
    CodexUserInput,
    McpOrAcpElicitation,
    AnswerEnvelope,
}

/// Strict schema and wire contract for interactive question exchanges.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionWireContract {
    #[serde(default)]
    pub wire_format: QuestionWireFormat,
    /// Require a non-empty string prompt/request ID on the envelope or question items.
    #[serde(default = "default_true")]
    pub require_nonempty_prompt_id: bool,
    /// Reject any question item attempting to claim the reserved `acp_url` ID.
    #[serde(default = "default_true")]
    pub disallow_reserved_url_id: bool,
    /// Validate option schemas with Otto's strict question parsers.
    #[serde(default = "default_true")]
    pub require_valid_option_schema: bool,
    /// Optional required `action` / `subtype` / `type` discriminator value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_action: Option<String>,
    /// Dot-separated paths that MUST be present and non-null on the wire frame.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_control_fields: Vec<String>,
    /// Answer keys that must be present inside the answer map (`content` / `answers` / `updatedInput.answers`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_answer_keys: Vec<String>,
}

impl Default for QuestionWireContract {
    fn default() -> Self {
        Self {
            wire_format: QuestionWireFormat::Auto,
            require_nonempty_prompt_id: true,
            disallow_reserved_url_id: true,
            require_valid_option_schema: true,
            expected_action: None,
            required_control_fields: Vec::new(),
            required_answer_keys: Vec::new(),
        }
    }
}

/// Expected normalized [`DriverEvent`] outcome from replaying wire lines.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EventExpectation {
    Ready {
        #[serde(default)]
        require_native_thread_id: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_model: Option<String>,
    },
    TextDeltaOrMessage {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        contains: Option<String>,
    },
    ApprovalRequest {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
        #[serde(default)]
        min_options: usize,
    },
    InteractiveQuestion {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
        #[serde(default)]
        min_questions: usize,
        #[serde(default = "default_true")]
        require_nonempty_ids: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        required_option_values: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        require_for_person: Option<bool>,
    },
    RequestClosed {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
    },
    Usage {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_input_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_output_tokens: Option<u64>,
    },
    ContextUsage {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_used_tokens: Option<u64>,
    },
    Error {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        class: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        contains: Option<String>,
    },
    Terminal {
        status: TurnTerminalStatus,
    },
    NoFatalError,
}

/// One step in a stored [`ProviderInteractionFixture`].
///
/// String fields inside `ReceiveLines`, `RespondApproval`, `RespondQuestion`,
/// and `DismissQuestion` support template placeholders resolved from prior
/// steps in the same fixture:
/// - `{{init_request_id}}` — unquoted `request_id` (or `id`) from `Start`'s first write
/// - `{{last_request_id}}` — unquoted `request_id` (or `id`) from the latest write
/// - `{{last_rpc_id}}` — raw JSON `id` token (number or quoted string) from the latest write
/// - `{{last_approval_id}}` — normalized `id` of the latest `DriverEvent::Request`
/// - `{{last_question_id}}` — normalized `id` of the latest `DriverEvent::Question`
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FixtureStep {
    Start {
        #[serde(default)]
        expect_writes_min: usize,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        expect_write_contains: Vec<String>,
    },
    ReceiveLines {
        lines: Vec<String>,
        #[serde(default)]
        streaming: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        expectations: Vec<EventExpectation>,
    },
    SendPrompt {
        turn_id: String,
        req: RuntimePromptReq,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        expect_write_contains: Vec<String>,
    },
    RespondApproval {
        request_id: String,
        decision: ApprovalDecision,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        expect_write_contains: Vec<String>,
    },
    RespondQuestion {
        request_id: String,
        answers: Vec<QuestionAnswer>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        expect_write_json_paths: Vec<JsonFieldExpectation>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        expect_write_contains: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        question_contract: Option<QuestionWireContract>,
    },
    DismissQuestion {
        request_id: String,
        action: QuestionDismissAction,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        expect_write_contains: Vec<String>,
    },
    Interrupt {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        expect_write_contains: Vec<String>,
        #[serde(default)]
        expect_signal: bool,
    },
    /// Validate a stored question prompt/response JSON payload directly against
    /// a [`QuestionWireContract`] (detecting missing/malformed prompt IDs,
    /// unsupported option schemas, unexpected wire shapes, and dropped control fields).
    ValidateQuestionPayload {
        payload: Value,
        #[serde(default)]
        contract: QuestionWireContract,
    },
}

/// Stored JSON-serializable interaction fixture replayed during CLI upgrade rehearsal.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderInteractionFixture {
    pub id: String,
    pub provider: RuntimeProvider,
    pub capability: CapabilityId,
    pub description: String,
    #[serde(default = "default_true")]
    pub required: bool,
    #[serde(default)]
    pub launch: FixtureLaunch,
    pub steps: Vec<FixtureStep>,
}

/// Specific class of protocol contract violation observed during rehearsal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MismatchKind {
    MissingOrMalformedPromptId,
    ReservedQuestionIdCollision,
    UnsupportedOptionSchema,
    UnexpectedWireShape,
    DroppedRequiredControlField,
    MissingExpectedEvent,
    DriverError,
    FatalProtocolError,
    WriteContractViolation,
    InvalidJsonPayload,
    NoFixturesConfigured,
}

/// Structured expected-vs-observed failure detail for a rehearsal step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContractMismatch {
    pub step_index: usize,
    pub fixture_id: String,
    pub capability: CapabilityId,
    pub mismatch_kind: MismatchKind,
    pub expected: String,
    pub observed: String,
    pub explanation: String,
}

/// Outcome of replaying a single [`ProviderInteractionFixture`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixtureResult {
    pub fixture_id: String,
    pub capability: CapabilityId,
    pub required: bool,
    pub passed: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mismatches: Vec<ContractMismatch>,
    pub observed_events: usize,
    pub observed_writes: usize,
}

/// Decision made by [`AdapterActivationGate`] or [`UpgradeRehearsalRunner`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RehearsalOutcome {
    Activated,
    Rejected,
    PassedDryRun,
}

/// Audit receipt recorded when a candidate adapter passes rehearsal and activates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RehearsalReceipt {
    pub receipt_id: String,
    pub provider: RuntimeProvider,
    pub candidate_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_version: Option<String>,
    pub passed_fixtures: Vec<String>,
    pub verified_capabilities: Vec<CapabilityId>,
    pub rehearsed_at: DateTime<Utc>,
}

/// Complete structured report produced by upgrade rehearsal and activation gating.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RehearsalReport {
    pub provider: RuntimeProvider,
    pub candidate_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retained_active_version: Option<String>,
    pub outcome: RehearsalOutcome,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed_fixtures: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed_capabilities: Vec<CapabilityId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub passed_fixtures: Vec<String>,
    pub results: Vec<FixtureResult>,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<RehearsalReceipt>,
}

impl RehearsalReport {
    pub fn passed(&self) -> bool {
        matches!(
            self.outcome,
            RehearsalOutcome::Activated | RehearsalOutcome::PassedDryRun
        )
    }
}

/// Builder closure for a candidate provider CLI adapter.
pub type DriverBuilder = Arc<dyn Fn() -> Box<dyn StructuredDriver> + Send + Sync>;

/// Candidate CLI adapter submitted to [`UpgradeRehearsalRunner`] or [`AdapterActivationGate`].
#[derive(Clone)]
pub struct AdapterCandidate {
    pub provider: RuntimeProvider,
    pub version: String,
    pub capabilities: ProviderCapabilities,
    build_driver: DriverBuilder,
}

impl AdapterCandidate {
    pub fn new(
        provider: RuntimeProvider,
        version: impl Into<String>,
        build_driver: impl Fn() -> Box<dyn StructuredDriver> + Send + Sync + 'static,
    ) -> Self {
        Self {
            provider,
            version: version.into(),
            capabilities: ProviderCapabilities::for_provider(provider),
            build_driver: Arc::new(build_driver),
        }
    }

    pub fn with_capabilities(mut self, capabilities: ProviderCapabilities) -> Self {
        self.capabilities = capabilities;
        self
    }

    pub fn build(&self) -> Box<dyn StructuredDriver> {
        (self.build_driver)()
    }
}

/// Serializable status snapshot of a currently active adapter in [`AdapterActivationGate`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveAdapterRecord {
    pub provider: RuntimeProvider,
    pub version: String,
    pub capabilities: ProviderCapabilities,
    pub activated_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<RehearsalReceipt>,
}

/// Navigate a dot-separated object path inside a JSON [`Value`].
fn json_path<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
    let mut cur = root;
    for segment in path.split('.') {
        cur = cur.as_object()?.get(segment)?;
    }
    Some(cur)
}

fn non_empty_string_at(root: &Value, path: &str) -> bool {
    json_path(root, path)
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
}

/// Validate a question prompt or question answer wire payload against a
/// [`QuestionWireContract`], returning every contract violation found.
pub fn validate_question_payload(
    fixture_id: &str,
    step_index: usize,
    capability: CapabilityId,
    payload: &Value,
    contract: &QuestionWireContract,
) -> Vec<ContractMismatch> {
    let mut out = Vec::new();
    let Some(obj) = payload.as_object() else {
        out.push(ContractMismatch {
            step_index,
            fixture_id: fixture_id.into(),
            capability,
            mismatch_kind: MismatchKind::UnexpectedWireShape,
            expected: "JSON object question payload".into(),
            observed: format!("{payload}"),
            explanation: "Question wire payload is not a JSON object.".into(),
        });
        return out;
    };

    // 1. Required control fields (dot-paths that must exist and be non-null).
    for field in &contract.required_control_fields {
        let present = json_path(payload, field).is_some_and(|v| !v.is_null());
        if !present {
            out.push(ContractMismatch {
                step_index,
                fixture_id: fixture_id.into(),
                capability,
                mismatch_kind: MismatchKind::DroppedRequiredControlField,
                expected: format!("required control field '{field}' present and non-null"),
                observed: format!("field '{field}' missing or null in {payload}"),
                explanation: format!(
                    "Question wire frame dropped required control field '{field}'."
                ),
            });
        }
    }

    // 2. Prompt / request / question ID check.
    if contract.require_nonempty_prompt_id {
        let has_id = non_empty_string_at(payload, "request_id")
            || non_empty_string_at(payload, "prompt_id")
            || non_empty_string_at(payload, "id")
            || non_empty_string_at(payload, "response.request_id")
            || obj
                .get("id")
                .is_some_and(|v| v.as_u64().is_some() || v.as_i64().is_some());
        if !has_id {
            out.push(ContractMismatch {
                step_index,
                fixture_id: fixture_id.into(),
                capability,
                mismatch_kind: MismatchKind::MissingOrMalformedPromptId,
                expected: "non-empty prompt/request identifier (request_id, prompt_id, id, or response.request_id)".into(),
                observed: format!("missing or empty identifier in {payload}"),
                explanation: "Question exchange is missing or has a malformed prompt/request ID.".into(),
            });
        }
    }

    // 3. Action / discriminator check when expected.
    if let Some(expected_action) = &contract.expected_action {
        let observed_action = json_path(payload, "action")
            .or_else(|| json_path(payload, "result.action"))
            .or_else(|| json_path(payload, "response.response.action"))
            .or_else(|| json_path(payload, "response.subtype"))
            .or_else(|| json_path(payload, "type"))
            .and_then(Value::as_str);
        if observed_action != Some(expected_action.as_str()) {
            out.push(ContractMismatch {
                step_index,
                fixture_id: fixture_id.into(),
                capability,
                mismatch_kind: MismatchKind::UnexpectedWireShape,
                expected: format!("action/discriminator '{expected_action}'"),
                observed: observed_action
                    .map(|s| format!("'{s}'"))
                    .unwrap_or_else(|| "missing".into()),
                explanation: format!(
                    "Question response wire shape had unexpected action/discriminator (expected '{expected_action}')."
                ),
            });
        }
    }

    // 4. Schema / wire-format validation.
    let effective_format = match contract.wire_format {
        QuestionWireFormat::Auto => {
            if obj.contains_key("requestedSchema")
                || obj.contains_key("requested_schema")
                || json_path(payload, "params.requestedSchema").is_some()
                || json_path(payload, "request.requested_schema").is_some()
            {
                QuestionWireFormat::McpOrAcpElicitation
            } else if json_path(payload, "request.input.questions").is_some() {
                QuestionWireFormat::ClaudeAskUserQuestion
            } else if obj.contains_key("questions")
                || json_path(payload, "params.questions").is_some()
            {
                QuestionWireFormat::CodexUserInput
            } else {
                QuestionWireFormat::AnswerEnvelope
            }
        }
        explicit => explicit,
    };

    if contract.require_valid_option_schema {
        match effective_format {
            QuestionWireFormat::ClaudeAskUserQuestion => {
                let target = json_path(payload, "request.input").unwrap_or(payload);
                if let Err(err) = native_questions(target, true) {
                    let kind = classify_question_parse_error(&err);
                    out.push(ContractMismatch {
                        step_index,
                        fixture_id: fixture_id.into(),
                        capability,
                        mismatch_kind: kind,
                        expected: "valid Claude AskUserQuestion schema".into(),
                        observed: err.clone(),
                        explanation: format!("Incompatible Claude question schema: {err}."),
                    });
                }
            }
            QuestionWireFormat::CodexUserInput => {
                let target = json_path(payload, "params").unwrap_or(payload);
                if let Err(err) = native_questions(target, false) {
                    let kind = classify_question_parse_error(&err);
                    out.push(ContractMismatch {
                        step_index,
                        fixture_id: fixture_id.into(),
                        capability,
                        mismatch_kind: kind,
                        expected: "valid Codex requestUserInput question schema".into(),
                        observed: err.clone(),
                        explanation: format!("Incompatible Codex question schema: {err}."),
                    });
                }
            }
            QuestionWireFormat::McpOrAcpElicitation => {
                let target = json_path(payload, "params")
                    .or_else(|| json_path(payload, "request"))
                    .unwrap_or(payload);
                let parsed = if target.get("requestedSchema").is_some()
                    && target.get("mode").and_then(Value::as_str) == Some("form")
                {
                    acp_form(target)
                } else {
                    mcp_elicitation(target)
                };
                if let Err(err) = parsed {
                    let kind = classify_question_parse_error(&err);
                    out.push(ContractMismatch {
                        step_index,
                        fixture_id: fixture_id.into(),
                        capability,
                        mismatch_kind: kind,
                        expected: "valid ACP/MCP elicitation form schema".into(),
                        observed: err.clone(),
                        explanation: format!("Incompatible elicitation question schema: {err}."),
                    });
                }
            }
            QuestionWireFormat::AnswerEnvelope => {
                // Verify answer map shape and any required answer keys.
                let answers_obj = json_path(payload, "response.response.updatedInput.answers")
                    .or_else(|| json_path(payload, "response.response.content"))
                    .or_else(|| json_path(payload, "result.answers"))
                    .or_else(|| json_path(payload, "result.content"))
                    .or_else(|| json_path(payload, "content"))
                    .or_else(|| json_path(payload, "answers"));
                match answers_obj {
                    Some(Value::Object(map)) => {
                        for key in &contract.required_answer_keys {
                            if !map.contains_key(key) {
                                out.push(ContractMismatch {
                                    step_index,
                                    fixture_id: fixture_id.into(),
                                    capability,
                                    mismatch_kind: MismatchKind::DroppedRequiredControlField,
                                    expected: format!("answer key '{key}' in response answers map"),
                                    observed: format!(
                                        "keys present: {:?}",
                                        map.keys().collect::<Vec<_>>()
                                    ),
                                    explanation: format!(
                                        "Question answer envelope omitted expected answer key '{key}'."
                                    ),
                                });
                            }
                        }
                    }
                    Some(other) => {
                        out.push(ContractMismatch {
                            step_index,
                            fixture_id: fixture_id.into(),
                            capability,
                            mismatch_kind: MismatchKind::UnexpectedWireShape,
                            expected: "JSON object for question answers/content map".into(),
                            observed: format!("{other}"),
                            explanation:
                                "Question response answers/content field has an unexpected non-object wire shape."
                                    .into(),
                        });
                    }
                    None if !contract.required_answer_keys.is_empty() => {
                        out.push(ContractMismatch {
                            step_index,
                            fixture_id: fixture_id.into(),
                            capability,
                            mismatch_kind: MismatchKind::UnexpectedWireShape,
                            expected:
                                "question answer map (answers / content / updatedInput.answers)"
                                    .into(),
                            observed: format!("no answers/content object in {payload}"),
                            explanation:
                                "Question answer envelope is missing the answers/content map."
                                    .into(),
                        });
                    }
                    None => {}
                }
            }
            QuestionWireFormat::Auto => {}
        }
    }

    // 5. Explicit reserved-ID check even on custom envelopes.
    if contract.disallow_reserved_url_id {
        let reserved_hit = json_path(payload, "question_id")
            .or_else(|| json_path(payload, "prompt_id"))
            .and_then(Value::as_str)
            == Some(URL_QUESTION);
        if reserved_hit {
            out.push(ContractMismatch {
                step_index,
                fixture_id: fixture_id.into(),
                capability,
                mismatch_kind: MismatchKind::ReservedQuestionIdCollision,
                expected: format!("question ID other than reserved '{URL_QUESTION}'"),
                observed: URL_QUESTION.into(),
                explanation: format!(
                    "Question payload attempted to use reserved question ID '{URL_QUESTION}'."
                ),
            });
        }
    }

    out
}

fn classify_question_parse_error(err: &str) -> MismatchKind {
    let lower = err.to_ascii_lowercase();
    if lower.contains("reserved") {
        MismatchKind::ReservedQuestionIdCollision
    } else if lower.contains("id")
        && (lower.contains("missing") || lower.contains("nonempty") || lower.contains("unique"))
    {
        MismatchKind::MissingOrMalformedPromptId
    } else {
        MismatchKind::UnsupportedOptionSchema
    }
}

#[derive(Default)]
struct ReplayVars {
    init_request_id: Option<String>,
    last_request_id: Option<String>,
    last_rpc_id: Option<String>,
    last_approval_id: Option<String>,
    last_question_id: Option<String>,
}

impl ReplayVars {
    fn observe_writes(&mut self, writes: &[String], is_start: bool) {
        for line in writes {
            let Ok(v) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if let Some(req_id) = v.get("request_id").and_then(Value::as_str) {
                if is_start && self.init_request_id.is_none() {
                    self.init_request_id = Some(req_id.to_string());
                }
                self.last_request_id = Some(req_id.to_string());
            }
            if let Some(id) = v.get("id") {
                let raw = id.to_string();
                let unquoted = match id {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                if is_start && self.init_request_id.is_none() {
                    self.init_request_id = Some(unquoted.clone());
                }
                self.last_request_id = Some(unquoted);
                self.last_rpc_id = Some(raw);
            }
        }
    }

    fn observe_events(&mut self, events: &[DriverEvent]) {
        for ev in events {
            match ev {
                DriverEvent::Request { id, .. } => {
                    self.last_approval_id = Some(id.clone());
                }
                DriverEvent::Question { id, .. } => {
                    self.last_question_id = Some(id.clone());
                }
                _ => {}
            }
        }
    }

    fn render(&self, template: &str) -> String {
        let mut s = template.to_string();
        if let Some(v) = &self.init_request_id {
            s = s.replace("{{init_request_id}}", v);
        }
        if let Some(v) = &self.last_request_id {
            s = s.replace("{{last_request_id}}", v);
        }
        if let Some(v) = &self.last_rpc_id {
            s = s.replace("{{last_rpc_id}}", v);
        }
        if let Some(v) = &self.last_approval_id {
            s = s.replace("{{last_approval_id}}", v);
        }
        if let Some(v) = &self.last_question_id {
            s = s.replace("{{last_question_id}}", v);
        }
        s
    }
}

fn check_event_expectation(
    fixture_id: &str,
    step_index: usize,
    capability: CapabilityId,
    events: &[DriverEvent],
    exp: &EventExpectation,
) -> Option<ContractMismatch> {
    match exp {
        EventExpectation::NoFatalError => {
            if let Some(DriverEvent::Fatal(f)) =
                events.iter().find(|e| matches!(e, DriverEvent::Fatal(_)))
            {
                return Some(ContractMismatch {
                    step_index,
                    fixture_id: fixture_id.into(),
                    capability,
                    mismatch_kind: MismatchKind::FatalProtocolError,
                    expected: "no DriverEvent::Fatal".into(),
                    observed: format!("Fatal({}: {})", f.class, f.message),
                    explanation: format!(
                        "Candidate adapter emitted a fatal protocol error: {}",
                        f.message
                    ),
                });
            }
            None
        }
        EventExpectation::Ready {
            require_native_thread_id,
            expected_model,
        } => {
            let matched = events.iter().any(|ev| match ev {
                DriverEvent::Ready {
                    native_thread_id,
                    model,
                } => {
                    let tid_ok = !*require_native_thread_id
                        || native_thread_id
                            .as_deref()
                            .is_some_and(|t| !t.trim().is_empty());
                    let model_ok = expected_model
                        .as_deref()
                        .is_none_or(|m| model.as_deref() == Some(m));
                    tid_ok && model_ok
                }
                _ => false,
            });
            if matched {
                None
            } else {
                Some(ContractMismatch {
                    step_index,
                    fixture_id: fixture_id.into(),
                    capability,
                    mismatch_kind: MismatchKind::MissingExpectedEvent,
                    expected: format!(
                        "DriverEvent::Ready (require_native_thread_id={require_native_thread_id}, expected_model={expected_model:?})"
                    ),
                    observed: summarize_events(events),
                    explanation: "Candidate adapter did not emit expected Ready handshake event."
                        .into(),
                })
            }
        }
        EventExpectation::TextDeltaOrMessage { contains } => {
            let mut combined = String::new();
            let mut saw_text = false;
            for ev in events {
                match ev {
                    DriverEvent::TextDelta { delta, .. } => {
                        saw_text = true;
                        combined.push_str(delta);
                    }
                    DriverEvent::TurnItem(item) => match &item.kind {
                        TurnItemKind::AssistantMessage { text, .. }
                        | TurnItemKind::Reasoning { text, .. } => {
                            saw_text = true;
                            combined.push_str(text);
                        }
                        _ => {}
                    },
                    _ => {}
                }
            }
            let ok = saw_text
                && contains
                    .as_deref()
                    .is_none_or(|needle| combined.contains(needle));
            if ok {
                None
            } else {
                Some(ContractMismatch {
                    step_index,
                    fixture_id: fixture_id.into(),
                    capability,
                    mismatch_kind: MismatchKind::MissingExpectedEvent,
                    expected: format!("streamed text containing {contains:?}"),
                    observed: if saw_text {
                        format!("text={combined:?}")
                    } else {
                        summarize_events(events)
                    },
                    explanation:
                        "Candidate adapter did not emit expected streaming text delta or assistant message."
                            .into(),
                })
            }
        }
        EventExpectation::ApprovalRequest {
            request_id,
            min_options,
        } => {
            let matched = events.iter().any(|ev| match ev {
                DriverEvent::Request { id, options, .. } => {
                    request_id.as_deref().is_none_or(|want| id == want)
                        && options.len() >= *min_options
                }
                _ => false,
            });
            if matched {
                None
            } else {
                Some(ContractMismatch {
                    step_index,
                    fixture_id: fixture_id.into(),
                    capability,
                    mismatch_kind: MismatchKind::MissingExpectedEvent,
                    expected: format!(
                        "DriverEvent::Request (id={request_id:?}, min_options={min_options})"
                    ),
                    observed: summarize_events(events),
                    explanation:
                        "Candidate adapter did not emit expected tool-call approval request.".into(),
                })
            }
        }
        EventExpectation::InteractiveQuestion {
            request_id,
            min_questions,
            require_nonempty_ids,
            required_option_values,
            require_for_person,
        } => {
            let question_ev = events.iter().find_map(|ev| match ev {
                DriverEvent::Question {
                    id,
                    questions,
                    for_person,
                    ..
                } => Some((id, questions, *for_person)),
                _ => None,
            });
            let Some((id, questions, for_person)) = question_ev else {
                return Some(ContractMismatch {
                    step_index,
                    fixture_id: fixture_id.into(),
                    capability,
                    mismatch_kind: MismatchKind::MissingExpectedEvent,
                    expected: format!(
                        "DriverEvent::Question (id={request_id:?}, min_questions={min_questions})"
                    ),
                    observed: summarize_events(events),
                    explanation:
                        "Candidate adapter did not emit a structured interactive question event."
                            .into(),
                });
            };
            if let Some(want_id) = request_id.as_deref() {
                if id != want_id {
                    return Some(ContractMismatch {
                        step_index,
                        fixture_id: fixture_id.into(),
                        capability,
                        mismatch_kind: MismatchKind::MissingOrMalformedPromptId,
                        expected: format!("question request_id '{want_id}'"),
                        observed: format!("question request_id '{id}'"),
                        explanation: "Question event request_id did not match contract.".into(),
                    });
                }
            }
            if questions.len() < *min_questions {
                return Some(ContractMismatch {
                    step_index,
                    fixture_id: fixture_id.into(),
                    capability,
                    mismatch_kind: MismatchKind::UnsupportedOptionSchema,
                    expected: format!("at least {min_questions} question(s)"),
                    observed: format!("{} question(s)", questions.len()),
                    explanation: "Question event contained fewer questions than expected.".into(),
                });
            }
            if *require_nonempty_ids
                && (id.trim().is_empty() || questions.iter().any(|q| q.id.trim().is_empty()))
            {
                return Some(ContractMismatch {
                    step_index,
                    fixture_id: fixture_id.into(),
                    capability,
                    mismatch_kind: MismatchKind::MissingOrMalformedPromptId,
                    expected: "non-empty request ID and question IDs".into(),
                    observed: format!(
                        "request_id={id:?}, question_ids={:?}",
                        questions.iter().map(|q| &q.id).collect::<Vec<_>>()
                    ),
                    explanation: "Question event carried an empty prompt or question ID.".into(),
                });
            }
            if let Some(want_fp) = require_for_person {
                if for_person != *want_fp {
                    return Some(ContractMismatch {
                        step_index,
                        fixture_id: fixture_id.into(),
                        capability,
                        mismatch_kind: MismatchKind::UnexpectedWireShape,
                        expected: format!("for_person={want_fp}"),
                        observed: format!("for_person={for_person}"),
                        explanation: "Question event had unexpected for_person routing flag."
                            .into(),
                    });
                }
            }
            for want_opt in required_option_values {
                let has_opt = questions
                    .iter()
                    .any(|q| q.options.iter().any(|o| o.value == *want_opt));
                if !has_opt {
                    return Some(ContractMismatch {
                        step_index,
                        fixture_id: fixture_id.into(),
                        capability,
                        mismatch_kind: MismatchKind::UnsupportedOptionSchema,
                        expected: format!("question option value '{want_opt}'"),
                        observed: format!(
                            "options={:?}",
                            questions
                                .iter()
                                .flat_map(|q| q.options.iter().map(|o| &o.value))
                                .collect::<Vec<_>>()
                        ),
                        explanation: format!(
                            "Question schema omitted expected option value '{want_opt}'."
                        ),
                    });
                }
            }
            None
        }
        EventExpectation::RequestClosed { request_id } => {
            let matched = events.iter().any(|ev| match ev {
                DriverEvent::RequestClosed {
                    request_id: got, ..
                } => request_id.as_deref().is_none_or(|want| got == want),
                _ => false,
            });
            if matched {
                None
            } else {
                Some(ContractMismatch {
                    step_index,
                    fixture_id: fixture_id.into(),
                    capability,
                    mismatch_kind: MismatchKind::MissingExpectedEvent,
                    expected: format!("DriverEvent::RequestClosed (id={request_id:?})"),
                    observed: summarize_events(events),
                    explanation: "Expected RequestClosed event was not emitted.".into(),
                })
            }
        }
        EventExpectation::Usage {
            min_input_tokens,
            min_output_tokens,
        } => {
            let matched = events.iter().any(|ev| match ev {
                DriverEvent::Usage(u) => {
                    min_input_tokens.is_none_or(|min| u.input_tokens >= min)
                        && min_output_tokens.is_none_or(|min| u.output_tokens >= min)
                }
                _ => false,
            });
            if matched {
                None
            } else {
                Some(ContractMismatch {
                    step_index,
                    fixture_id: fixture_id.into(),
                    capability,
                    mismatch_kind: MismatchKind::MissingExpectedEvent,
                    expected: format!(
                        "DriverEvent::Usage (min_input={min_input_tokens:?}, min_output={min_output_tokens:?})"
                    ),
                    observed: summarize_events(events),
                    explanation:
                        "Expected token usage framing event was missing or under-reported.".into(),
                })
            }
        }
        EventExpectation::ContextUsage { min_used_tokens } => {
            let matched = events.iter().any(|ev| match ev {
                DriverEvent::ContextUsage(u) => {
                    min_used_tokens.is_none_or(|min| u.used_tokens >= min)
                }
                _ => false,
            });
            if matched {
                None
            } else {
                Some(ContractMismatch {
                    step_index,
                    fixture_id: fixture_id.into(),
                    capability,
                    mismatch_kind: MismatchKind::MissingExpectedEvent,
                    expected: format!(
                        "DriverEvent::ContextUsage (min_used_tokens={min_used_tokens:?})"
                    ),
                    observed: summarize_events(events),
                    explanation: "Expected context usage event was not emitted.".into(),
                })
            }
        }
        EventExpectation::Error { class, contains } => {
            let matched = events.iter().any(|ev| match ev {
                DriverEvent::Error(f) | DriverEvent::Fatal(f) => {
                    class.as_deref().is_none_or(|c| f.class == c)
                        && contains.as_deref().is_none_or(|n| f.message.contains(n))
                }
                DriverEvent::Terminal {
                    failure: Some(f), ..
                } => {
                    class.as_deref().is_none_or(|c| f.class == c)
                        && contains.as_deref().is_none_or(|n| f.message.contains(n))
                }
                _ => false,
            });
            if matched {
                None
            } else {
                Some(ContractMismatch {
                    step_index,
                    fixture_id: fixture_id.into(),
                    capability,
                    mismatch_kind: MismatchKind::MissingExpectedEvent,
                    expected: format!("error framing (class={class:?}, contains={contains:?})"),
                    observed: summarize_events(events),
                    explanation: "Expected error framing event was not emitted.".into(),
                })
            }
        }
        EventExpectation::Terminal { status } => {
            let matched = events
                .iter()
                .any(|ev| matches!(ev, DriverEvent::Terminal { status: got, .. } if got == status));
            if matched {
                None
            } else {
                Some(ContractMismatch {
                    step_index,
                    fixture_id: fixture_id.into(),
                    capability,
                    mismatch_kind: MismatchKind::MissingExpectedEvent,
                    expected: format!("DriverEvent::Terminal({status:?})"),
                    observed: summarize_events(events),
                    explanation: format!(
                        "Candidate adapter did not settle turn with expected terminal status {status:?}."
                    ),
                })
            }
        }
    }
}

fn summarize_events(events: &[DriverEvent]) -> String {
    if events.is_empty() {
        return "[]".into();
    }
    let tags: Vec<&'static str> = events
        .iter()
        .map(|e| match e {
            DriverEvent::Ready { .. } => "Ready",
            DriverEvent::CapabilitiesChanged => "CapabilitiesChanged",
            DriverEvent::EffortApplied { .. } => "EffortApplied",
            DriverEvent::ModelApplied { .. } => "ModelApplied",
            DriverEvent::ModelNotApplied => "ModelNotApplied",
            DriverEvent::Interjection { .. } => "Interjection",
            DriverEvent::TurnItem(_) => "TurnItem",
            DriverEvent::TextDelta { .. } => "TextDelta",
            DriverEvent::Plan { .. } => "Plan",
            DriverEvent::CommandOutput { .. } => "CommandOutput",
            DriverEvent::Request { .. } => "Request",
            DriverEvent::Question { .. } => "Question",
            DriverEvent::RequestClosed { .. } => "RequestClosed",
            DriverEvent::Usage(_) => "Usage",
            DriverEvent::TurnCost(_) => "TurnCost",
            DriverEvent::ContextUsage(_) => "ContextUsage",
            DriverEvent::Goal(_) => "Goal",
            DriverEvent::ClientCall { .. } => "ClientCall",
            DriverEvent::AgentSettings { .. } => "AgentSettings",
            DriverEvent::Commands(_) => "Commands",
            DriverEvent::McpServers { .. } => "McpServers",
            DriverEvent::Title(_) => "Title",
            DriverEvent::TurnStarted { .. } => "TurnStarted",
            DriverEvent::BackgroundTasks(_) => "BackgroundTasks",
            DriverEvent::TaskStopAnswered { .. } => "TaskStopAnswered",
            DriverEvent::Terminal { .. } => "Terminal",
            DriverEvent::Error(_) => "Error",
            DriverEvent::Fatal(_) => "Fatal",
        })
        .collect();
    format!("[{}]", tags.join(", "))
}

/// Deterministic rehearsal runner that replays stored [`ProviderInteractionFixture`]s
/// against candidate [`StructuredDriver`] instances.
#[derive(Debug, Clone, Default)]
pub struct UpgradeRehearsalRunner {
    fixtures: Vec<ProviderInteractionFixture>,
}

impl UpgradeRehearsalRunner {
    pub fn new(fixtures: Vec<ProviderInteractionFixture>) -> Self {
        Self { fixtures }
    }

    pub fn for_provider_builtins(provider: RuntimeProvider) -> Self {
        Self {
            fixtures: builtin_fixtures_for(provider),
        }
    }

    pub fn add_fixture(&mut self, fixture: ProviderInteractionFixture) {
        self.fixtures.push(fixture);
    }

    pub fn fixtures(&self) -> &[ProviderInteractionFixture] {
        &self.fixtures
    }

    /// Replay a single fixture against a fresh driver built from `candidate`.
    pub fn replay_fixture(
        &self,
        candidate: &AdapterCandidate,
        fixture: &ProviderInteractionFixture,
    ) -> FixtureResult {
        let mut driver = candidate.build();
        let launch_ctx = LaunchContext::from(&fixture.launch);
        let mut vars = ReplayVars::default();
        let mut mismatches = Vec::new();
        let mut observed_events = 0usize;
        let mut observed_writes = 0usize;

        for (step_index, step) in fixture.steps.iter().enumerate() {
            match step {
                FixtureStep::Start {
                    expect_writes_min,
                    expect_write_contains,
                } => {
                    let out = driver.start(&launch_ctx);
                    observed_events += out.events.len();
                    observed_writes += out.writes.len();
                    vars.observe_writes(&out.writes, true);
                    vars.observe_events(&out.events);

                    if out.writes.len() < *expect_writes_min {
                        mismatches.push(ContractMismatch {
                            step_index,
                            fixture_id: fixture.id.clone(),
                            capability: fixture.capability,
                            mismatch_kind: MismatchKind::WriteContractViolation,
                            expected: format!("at least {expect_writes_min} handshake write(s)"),
                            observed: format!("{} write(s)", out.writes.len()),
                            explanation:
                                "Candidate adapter emitted fewer handshake writes than required."
                                    .into(),
                        });
                    }
                    check_writes_contain(
                        &fixture.id,
                        step_index,
                        fixture.capability,
                        &out.writes,
                        expect_write_contains,
                        &mut mismatches,
                    );
                }
                FixtureStep::ReceiveLines {
                    lines,
                    streaming,
                    expectations,
                } => {
                    let mut step_events = Vec::new();
                    let mut step_writes = Vec::new();
                    for raw in lines {
                        let rendered = vars.render(raw);
                        let out = if *streaming {
                            driver.on_line_streaming(&rendered)
                        } else {
                            driver.on_line(&rendered)
                        };
                        vars.observe_writes(&out.writes, false);
                        vars.observe_events(&out.events);
                        step_events.extend(out.events);
                        step_writes.extend(out.writes);
                    }
                    observed_events += step_events.len();
                    observed_writes += step_writes.len();
                    for exp in expectations {
                        if let Some(m) = check_event_expectation(
                            &fixture.id,
                            step_index,
                            fixture.capability,
                            &step_events,
                            exp,
                        ) {
                            mismatches.push(m);
                        }
                    }
                }
                FixtureStep::SendPrompt {
                    turn_id,
                    req,
                    expect_write_contains,
                } => match driver.prompt(turn_id, req) {
                    Ok(out) => {
                        observed_events += out.events.len();
                        observed_writes += out.writes.len();
                        vars.observe_writes(&out.writes, false);
                        vars.observe_events(&out.events);
                        check_writes_contain(
                            &fixture.id,
                            step_index,
                            fixture.capability,
                            &out.writes,
                            expect_write_contains,
                            &mut mismatches,
                        );
                    }
                    Err(e) => {
                        mismatches.push(ContractMismatch {
                            step_index,
                            fixture_id: fixture.id.clone(),
                            capability: fixture.capability,
                            mismatch_kind: MismatchKind::DriverError,
                            expected: format!("driver.prompt('{turn_id}') accepted"),
                            observed: e.to_string(),
                            explanation: format!(
                                "Candidate adapter rejected prompt during rehearsal: {e}"
                            ),
                        });
                    }
                },
                FixtureStep::RespondApproval {
                    request_id,
                    decision,
                    expect_write_contains,
                } => {
                    let resolved_id = vars.render(request_id);
                    match driver.respond(&resolved_id, *decision) {
                        Ok(out) => {
                            observed_events += out.events.len();
                            observed_writes += out.writes.len();
                            vars.observe_writes(&out.writes, false);
                            vars.observe_events(&out.events);
                            check_writes_contain(
                                &fixture.id,
                                step_index,
                                fixture.capability,
                                &out.writes,
                                expect_write_contains,
                                &mut mismatches,
                            );
                        }
                        Err(e) => {
                            mismatches.push(ContractMismatch {
                                step_index,
                                fixture_id: fixture.id.clone(),
                                capability: fixture.capability,
                                mismatch_kind: MismatchKind::DriverError,
                                expected: format!(
                                    "driver.respond('{resolved_id}', {decision:?}) accepted"
                                ),
                                observed: e.to_string(),
                                explanation: format!(
                                    "Candidate adapter failed approval response: {e}"
                                ),
                            });
                        }
                    }
                }
                FixtureStep::RespondQuestion {
                    request_id,
                    answers,
                    expect_write_json_paths,
                    expect_write_contains,
                    question_contract,
                } => {
                    let resolved_id = vars.render(request_id);
                    match driver.respond_question(&resolved_id, answers) {
                        Ok(out) => {
                            observed_events += out.events.len();
                            observed_writes += out.writes.len();
                            vars.observe_writes(&out.writes, false);
                            vars.observe_events(&out.events);
                            check_writes_contain(
                                &fixture.id,
                                step_index,
                                fixture.capability,
                                &out.writes,
                                expect_write_contains,
                                &mut mismatches,
                            );
                            if out.writes.is_empty() {
                                mismatches.push(ContractMismatch {
                                    step_index,
                                    fixture_id: fixture.id.clone(),
                                    capability: fixture.capability,
                                    mismatch_kind: MismatchKind::UnexpectedWireShape,
                                    expected: "at least one outbound JSON response write for question answer".into(),
                                    observed: "0 writes".into(),
                                    explanation:
                                        "Candidate adapter accepted respond_question without emitting any wire response."
                                            .into(),
                                });
                            } else {
                                let parsed_writes: Vec<Value> = out
                                    .writes
                                    .iter()
                                    .filter_map(|w| match serde_json::from_str::<Value>(w) {
                                        Ok(v) => Some(v),
                                        Err(e) => {
                                            mismatches.push(ContractMismatch {
                                                step_index,
                                                fixture_id: fixture.id.clone(),
                                                capability: fixture.capability,
                                                mismatch_kind: MismatchKind::InvalidJsonPayload,
                                                expected: "valid JSON question response wire line"
                                                    .into(),
                                                observed: format!("{e}: {w}"),
                                                explanation:
                                                    "Candidate adapter emitted malformed non-JSON question response."
                                                        .into(),
                                            });
                                            None
                                        }
                                    })
                                    .collect();

                                for field_exp in expect_write_json_paths {
                                    let matched = parsed_writes.iter().any(|doc| {
                                        let Some(val) = json_path(doc, &field_exp.path) else {
                                            return false;
                                        };
                                        if val.is_null() {
                                            return false;
                                        }
                                        field_exp.equals.as_ref().is_none_or(|want| val == want)
                                    });
                                    if !matched {
                                        let has_path = parsed_writes.iter().any(|doc| {
                                            json_path(doc, &field_exp.path)
                                                .is_some_and(|v| !v.is_null())
                                        });
                                        let kind = if has_path {
                                            MismatchKind::UnexpectedWireShape
                                        } else {
                                            MismatchKind::DroppedRequiredControlField
                                        };
                                        mismatches.push(ContractMismatch {
                                            step_index,
                                            fixture_id: fixture.id.clone(),
                                            capability: fixture.capability,
                                            mismatch_kind: kind,
                                            expected: match &field_exp.equals {
                                                Some(v) => format!("{} == {v}", field_exp.path),
                                                None => format!(
                                                    "{} present and non-null",
                                                    field_exp.path
                                                ),
                                            },
                                            observed: format!("{parsed_writes:?}"),
                                            explanation: format!(
                                                "Question response violated wire contract at '{}'.",
                                                field_exp.path
                                            ),
                                        });
                                    }
                                }

                                if let Some(contract) = question_contract {
                                    if let Some(first_doc) = parsed_writes.first() {
                                        mismatches.extend(validate_question_payload(
                                            &fixture.id,
                                            step_index,
                                            fixture.capability,
                                            first_doc,
                                            contract,
                                        ));
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            mismatches.push(ContractMismatch {
                                step_index,
                                fixture_id: fixture.id.clone(),
                                capability: fixture.capability,
                                mismatch_kind: MismatchKind::DriverError,
                                expected: format!(
                                    "driver.respond_question('{resolved_id}') accepted"
                                ),
                                observed: e.to_string(),
                                explanation: format!(
                                    "Candidate adapter failed interactive question response: {e}"
                                ),
                            });
                        }
                    }
                }
                FixtureStep::DismissQuestion {
                    request_id,
                    action,
                    expect_write_contains,
                } => {
                    let resolved_id = vars.render(request_id);
                    match driver.dismiss_question(&resolved_id, *action) {
                        Ok(out) => {
                            observed_events += out.events.len();
                            observed_writes += out.writes.len();
                            vars.observe_writes(&out.writes, false);
                            vars.observe_events(&out.events);
                            check_writes_contain(
                                &fixture.id,
                                step_index,
                                fixture.capability,
                                &out.writes,
                                expect_write_contains,
                                &mut mismatches,
                            );
                        }
                        Err(e) => {
                            mismatches.push(ContractMismatch {
                                step_index,
                                fixture_id: fixture.id.clone(),
                                capability: fixture.capability,
                                mismatch_kind: MismatchKind::DriverError,
                                expected: format!(
                                    "driver.dismiss_question('{resolved_id}', {action:?}) accepted"
                                ),
                                observed: e.to_string(),
                                explanation: format!(
                                    "Candidate adapter failed question dismissal: {e}"
                                ),
                            });
                        }
                    }
                }
                FixtureStep::Interrupt {
                    expect_write_contains,
                    expect_signal,
                } => {
                    let out = driver.interrupt();
                    observed_events += out.events.len();
                    observed_writes += out.writes.len();
                    vars.observe_writes(&out.writes, false);
                    vars.observe_events(&out.events);
                    check_writes_contain(
                        &fixture.id,
                        step_index,
                        fixture.capability,
                        &out.writes,
                        expect_write_contains,
                        &mut mismatches,
                    );
                    if *expect_signal && out.signal.is_none() {
                        mismatches.push(ContractMismatch {
                            step_index,
                            fixture_id: fixture.id.clone(),
                            capability: fixture.capability,
                            mismatch_kind: MismatchKind::WriteContractViolation,
                            expected: "ChildSignal::Interrupt".into(),
                            observed: "None".into(),
                            explanation:
                                "Candidate adapter did not emit expected interrupt signal.".into(),
                        });
                    }
                }
                FixtureStep::ValidateQuestionPayload { payload, contract } => {
                    mismatches.extend(validate_question_payload(
                        &fixture.id,
                        step_index,
                        fixture.capability,
                        payload,
                        contract,
                    ));
                }
            }
        }

        FixtureResult {
            fixture_id: fixture.id.clone(),
            capability: fixture.capability,
            required: fixture.required,
            passed: mismatches.is_empty(),
            mismatches,
            observed_events,
            observed_writes,
        }
    }

    /// Rehearse `candidate` against all matching fixtures (dry-run; does not mutate any gate).
    pub fn rehearse(
        &self,
        candidate: &AdapterCandidate,
        retained_active_version: Option<&str>,
    ) -> RehearsalReport {
        let matching: Vec<&ProviderInteractionFixture> = self
            .fixtures
            .iter()
            .filter(|f| f.provider == candidate.provider)
            .collect();

        if matching.is_empty() {
            let mismatch = ContractMismatch {
                step_index: 0,
                fixture_id: format!("{}-missing-fixtures", candidate.provider.as_str()),
                capability: CapabilityId::HandshakeInit,
                mismatch_kind: MismatchKind::NoFixturesConfigured,
                expected: "at least one stored interaction fixture for provider".into(),
                observed: "0 fixtures".into(),
                explanation: format!(
                    "Cannot activate candidate '{}' ({}) without stored rehearsal fixtures.",
                    candidate.provider.as_str(),
                    candidate.version
                ),
            };
            let result = FixtureResult {
                fixture_id: mismatch.fixture_id.clone(),
                capability: mismatch.capability,
                required: true,
                passed: false,
                mismatches: vec![mismatch],
                observed_events: 0,
                observed_writes: 0,
            };
            return RehearsalReport {
                provider: candidate.provider,
                candidate_version: candidate.version.clone(),
                retained_active_version: retained_active_version.map(str::to_string),
                outcome: RehearsalOutcome::Rejected,
                failed_fixtures: vec![result.fixture_id.clone()],
                failed_capabilities: vec![CapabilityId::HandshakeInit],
                passed_fixtures: Vec::new(),
                results: vec![result],
                summary: format!(
                    "Rehearsal rejected '{}' candidate {}: no stored interaction fixtures configured; active adapter '{}' retained.",
                    candidate.provider.as_str(),
                    candidate.version,
                    retained_active_version.unwrap_or("none")
                ),
                receipt: None,
            };
        }

        let mut results = Vec::with_capacity(matching.len());
        let mut passed_fixtures = Vec::new();
        let mut failed_fixtures = Vec::new();
        let mut failed_caps_set: BTreeSet<CapabilityId> = BTreeSet::new();

        for fixture in matching {
            let res = self.replay_fixture(candidate, fixture);
            if res.passed {
                passed_fixtures.push(res.fixture_id.clone());
            } else if res.required {
                failed_fixtures.push(res.fixture_id.clone());
                failed_caps_set.insert(res.capability);
            }
            results.push(res);
        }

        let failed_capabilities: Vec<CapabilityId> = failed_caps_set.into_iter().collect();
        let ok = failed_fixtures.is_empty();
        let outcome = if ok {
            RehearsalOutcome::PassedDryRun
        } else {
            RehearsalOutcome::Rejected
        };

        let summary = if ok {
            format!(
                "Rehearsal passed for '{}' candidate {} across {} fixture(s).",
                candidate.provider.as_str(),
                candidate.version,
                passed_fixtures.len()
            )
        } else {
            let cap_labels: Vec<&str> = failed_capabilities.iter().map(|c| c.label()).collect();
            let retained = retained_active_version
                .map(|v| format!(" Working adapter '{v}' remains active and available."))
                .unwrap_or_default();
            format!(
                "Rehearsal rejected '{}' candidate {}: {} required fixture(s) failed ({}) affecting capability/capabilities [{}].{}",
                candidate.provider.as_str(),
                candidate.version,
                failed_fixtures.len(),
                failed_fixtures.join(", "),
                cap_labels.join(", "),
                retained
            )
        };

        RehearsalReport {
            provider: candidate.provider,
            candidate_version: candidate.version.clone(),
            retained_active_version: retained_active_version.map(str::to_string),
            outcome,
            failed_fixtures,
            failed_capabilities,
            passed_fixtures,
            results,
            summary,
            receipt: None,
        }
    }
}

fn check_writes_contain(
    fixture_id: &str,
    step_index: usize,
    capability: CapabilityId,
    writes: &[String],
    needles: &[String],
    mismatches: &mut Vec<ContractMismatch>,
) {
    for needle in needles {
        if !writes.iter().any(|w| w.contains(needle.as_str())) {
            mismatches.push(ContractMismatch {
                step_index,
                fixture_id: fixture_id.into(),
                capability,
                mismatch_kind: MismatchKind::WriteContractViolation,
                expected: format!("outbound write containing '{needle}'"),
                observed: format!("{writes:?}"),
                explanation: format!(
                    "Candidate adapter outbound wire frames did not contain expected token '{needle}'."
                ),
            });
        }
    }
}

#[derive(Clone)]
struct ActiveEntry {
    version: String,
    capabilities: ProviderCapabilities,
    build_driver: DriverBuilder,
    activated_at: DateTime<Utc>,
    receipt: Option<RehearsalReceipt>,
}

#[derive(Default)]
struct GateSlot {
    active: Option<ActiveEntry>,
    previous: Option<ActiveEntry>,
    fixtures: Vec<ProviderInteractionFixture>,
    receipts: Vec<RehearsalReceipt>,
}

/// Live adapter registry and upgrade activation gate.
///
/// Implements [`DriverFactory`] so [`super::AgentRuntime`] can obtain live
/// drivers directly through the gate while upgrades are rehearsed safely
/// off-path before flipping the active adapter pointer.
pub struct AdapterActivationGate {
    slots: RwLock<HashMap<RuntimeProvider, GateSlot>>,
}

impl Default for AdapterActivationGate {
    fn default() -> Self {
        Self::new()
    }
}

impl AdapterActivationGate {
    pub fn new() -> Self {
        Self {
            slots: RwLock::new(HashMap::new()),
        }
    }

    /// Build a gate pre-populated with Otto's built-in structured drivers and
    /// canonical interaction fixture suites.
    pub fn with_defaults() -> Self {
        let gate = Self::new();
        for provider in RuntimeProvider::ALL {
            let candidate = AdapterCandidate::new(provider, "builtin-1.0.0", move || {
                build_builtin_driver(provider)
            });
            gate.register_working_adapter(candidate);
            let fixtures = builtin_fixtures_for(provider);
            if !fixtures.is_empty() {
                gate.set_fixtures(provider, fixtures);
            }
        }
        gate
    }

    /// Install an already-working baseline adapter without rehearsing it.
    pub fn register_working_adapter(&self, adapter: AdapterCandidate) {
        let mut slots = self.slots.write().unwrap_or_else(|e| e.into_inner());
        let slot = slots.entry(adapter.provider).or_default();
        slot.active = Some(ActiveEntry {
            version: adapter.version,
            capabilities: adapter.capabilities,
            build_driver: adapter.build_driver,
            activated_at: Utc::now(),
            receipt: None,
        });
    }

    /// Replace the stored rehearsal fixtures for `provider`.
    pub fn set_fixtures(
        &self,
        provider: RuntimeProvider,
        fixtures: Vec<ProviderInteractionFixture>,
    ) {
        let mut slots = self.slots.write().unwrap_or_else(|e| e.into_inner());
        slots.entry(provider).or_default().fixtures = fixtures;
    }

    /// Append one stored rehearsal fixture for its provider.
    pub fn add_fixture(&self, fixture: ProviderInteractionFixture) {
        let mut slots = self.slots.write().unwrap_or_else(|e| e.into_inner());
        slots
            .entry(fixture.provider)
            .or_default()
            .fixtures
            .push(fixture);
    }

    /// Inspect stored fixtures for `provider`.
    pub fn fixtures_for(&self, provider: RuntimeProvider) -> Vec<ProviderInteractionFixture> {
        let slots = self.slots.read().unwrap_or_else(|e| e.into_inner());
        slots
            .get(&provider)
            .map(|s| s.fixtures.clone())
            .unwrap_or_default()
    }

    /// Current active adapter metadata for `provider`.
    pub fn active_adapter(&self, provider: RuntimeProvider) -> Option<ActiveAdapterRecord> {
        let slots = self.slots.read().unwrap_or_else(|e| e.into_inner());
        let slot = slots.get(&provider)?;
        let active = slot.active.as_ref()?;
        Some(ActiveAdapterRecord {
            provider,
            version: active.version.clone(),
            capabilities: active.capabilities.clone(),
            activated_at: active.activated_at,
            previous_version: slot.previous.as_ref().map(|p| p.version.clone()),
            receipt: active.receipt.clone(),
        })
    }

    /// Recorded activation receipts for `provider`, oldest first.
    pub fn receipts(&self, provider: RuntimeProvider) -> Vec<RehearsalReceipt> {
        let slots = self.slots.read().unwrap_or_else(|e| e.into_inner());
        slots
            .get(&provider)
            .map(|s| s.receipts.clone())
            .unwrap_or_default()
    }

    /// Dry-run rehearsal against the gate's stored fixtures without mutating active state.
    pub fn rehearse_candidate(&self, candidate: &AdapterCandidate) -> RehearsalReport {
        let (fixtures, retained_version) = {
            let slots = self.slots.read().unwrap_or_else(|e| e.into_inner());
            let slot = slots.get(&candidate.provider);
            (
                slot.map(|s| s.fixtures.clone()).unwrap_or_default(),
                slot.and_then(|s| s.active.as_ref().map(|a| a.version.clone())),
            )
        };
        UpgradeRehearsalRunner::new(fixtures).rehearse(candidate, retained_version.as_deref())
    }

    /// Rehearse `candidate` against all stored fixtures for its provider and
    /// flip the active adapter pointer ONLY if every required fixture passes.
    ///
    /// On failure, the previously active working adapter remains active and
    /// available, and the returned [`RehearsalReport`] identifies the failed
    /// fixture(s), failed [`CapabilityId`]s, and contract mismatches.
    pub fn rehearse_and_activate(&self, candidate: AdapterCandidate) -> RehearsalReport {
        let mut report = self.rehearse_candidate(&candidate);
        if !report.passed() {
            return report;
        }

        let mut verified_caps: BTreeSet<CapabilityId> = BTreeSet::new();
        for res in &report.results {
            if res.passed {
                verified_caps.insert(res.capability);
            }
        }

        let now = Utc::now();
        let mut slots = self.slots.write().unwrap_or_else(|e| e.into_inner());
        let slot = slots.entry(candidate.provider).or_default();
        let previous_version = slot.active.as_ref().map(|a| a.version.clone());

        let receipt = RehearsalReceipt {
            receipt_id: format!("rehearsal-{}", new_id()),
            provider: candidate.provider,
            candidate_version: candidate.version.clone(),
            previous_version: previous_version.clone(),
            passed_fixtures: report.passed_fixtures.clone(),
            verified_capabilities: verified_caps.into_iter().collect(),
            rehearsed_at: now,
        };

        if let Some(prev) = slot.active.take() {
            slot.previous = Some(prev);
        }
        slot.active = Some(ActiveEntry {
            version: candidate.version.clone(),
            capabilities: candidate.capabilities,
            build_driver: candidate.build_driver,
            activated_at: now,
            receipt: Some(receipt.clone()),
        });
        slot.receipts.push(receipt.clone());

        report.outcome = RehearsalOutcome::Activated;
        report.retained_active_version = None;
        report.receipt = Some(receipt);
        report.summary = format!(
            "Activated '{}' adapter {} after passing {} rehearsal fixture(s){}.",
            candidate.provider.as_str(),
            candidate.version,
            report.passed_fixtures.len(),
            previous_version
                .as_deref()
                .map(|p| format!(" (replaced '{p}')"))
                .unwrap_or_default()
        );
        report
    }

    /// Build a driver for `provider` pointing at a concrete CLI executable path
    /// (used for staged CLI upgrade rehearsal & activation, OT-04.03).
    pub fn build_driver_with_program(
        provider: RuntimeProvider,
        program: impl Into<String>,
    ) -> Box<dyn StructuredDriver> {
        build_builtin_driver_with_program(provider, &program.into())
    }

    /// Inspect all currently active adapters across registered providers.
    pub fn all_active_adapters(&self) -> Vec<ActiveAdapterRecord> {
        let mut out = Vec::new();
        for p in RuntimeProvider::ALL {
            if let Some(rec) = self.active_adapter(p) {
                out.push(rec);
            }
        }
        out
    }

    /// Stage a concrete CLI executable binary for `provider`, probe its live
    /// stdio protocol interactions against the driver and stored rehearsal
    /// fixtures (including interactive-question wire contracts), and activate
    /// it ONLY when every required check passes (OT-04.03).
    ///
    /// On failure, the previously active working executable/adapter remains
    /// active and unchanged, and the returned [`RehearsalReport`] identifies
    /// the failed capabilities and mismatches.
    pub fn rehearse_staged_cli(
        &self,
        provider: RuntimeProvider,
        candidate_version: impl Into<String>,
        executable_path: impl Into<String>,
        probe_live_binary: bool,
        activate: bool,
    ) -> RehearsalReport {
        let version = candidate_version.into();
        let program = executable_path.into();
        let retained_version = self.active_adapter(provider).map(|a| a.version);

        // 1. Verify staged executable exists when given an explicit path.
        let path = std::path::Path::new(&program);
        if (path.is_absolute() || program.contains(std::path::MAIN_SEPARATOR)) && !path.is_file() {
            let mismatch = ContractMismatch {
                step_index: 0,
                fixture_id: format!("{}-staged-cli-executable", provider.as_str()),
                capability: CapabilityId::HandshakeInit,
                mismatch_kind: MismatchKind::DriverError,
                expected: format!("existing staged CLI executable at '{program}'"),
                observed: "file not found".into(),
                explanation: format!(
                    "Staged CLI candidate '{program}' does not exist; retaining active working executable."
                ),
            };
            let result = FixtureResult {
                fixture_id: mismatch.fixture_id.clone(),
                capability: CapabilityId::HandshakeInit,
                required: true,
                passed: false,
                mismatches: vec![mismatch],
                observed_events: 0,
                observed_writes: 0,
            };
            return RehearsalReport {
                provider,
                candidate_version: version.clone(),
                retained_active_version: retained_version.clone(),
                outcome: RehearsalOutcome::Rejected,
                failed_fixtures: vec![result.fixture_id.clone()],
                failed_capabilities: vec![CapabilityId::HandshakeInit],
                passed_fixtures: Vec::new(),
                results: vec![result],
                summary: format!(
                    "Rehearsal rejected '{}' candidate {version}: staged CLI executable '{program}' was not found; active adapter '{}' retained.",
                    provider.as_str(),
                    retained_version.as_deref().unwrap_or("none")
                ),
                receipt: None,
            };
        }

        // 2. When `probe_live_binary` is requested, spawn the staged CLI binary
        //    and drive a bounded stdio handshake + prompt/question wire probe
        //    so a broken CLI binary alone fails activation even when the Rust
        //    driver code is unchanged.
        let live_probe_result = if probe_live_binary {
            Some(probe_staged_cli_binary(provider, &program))
        } else {
            None
        };

        let prog_clone = program.clone();
        let candidate = AdapterCandidate::new(provider, version.clone(), move || {
            build_builtin_driver_with_program(provider, &prog_clone)
        });

        let mut report = self.rehearse_candidate(&candidate);
        if let Some(probe_res) = live_probe_result {
            if !probe_res.passed {
                report.failed_fixtures.push(probe_res.fixture_id.clone());
                if !report.failed_capabilities.contains(&probe_res.capability) {
                    report.failed_capabilities.push(probe_res.capability);
                }
                report.outcome = RehearsalOutcome::Rejected;
                report.retained_active_version = retained_version.clone();
                let cap_labels: Vec<&str> = report
                    .failed_capabilities
                    .iter()
                    .map(|c| c.label())
                    .collect();
                report.summary = format!(
                    "Rehearsal rejected '{}' staged CLI {version} ('{program}'): {} failed fixture(s) ({}) affecting [{}]. Working adapter '{}' remains active.",
                    provider.as_str(),
                    report.failed_fixtures.len(),
                    report.failed_fixtures.join(", "),
                    cap_labels.join(", "),
                    retained_version.as_deref().unwrap_or("none")
                );
            } else {
                report.passed_fixtures.push(probe_res.fixture_id.clone());
            }
            report.results.push(probe_res);
        }

        if !report.passed() {
            return report;
        }
        if activate {
            let mut activated = self.rehearse_and_activate(candidate);
            // Carry live probe result onto the activation report as well.
            if let Some(last) = report.results.last() {
                if last.fixture_id.ends_with("-live-cli-probe") {
                    if !activated.passed_fixtures.contains(&last.fixture_id) {
                        activated.passed_fixtures.push(last.fixture_id.clone());
                    }
                    activated.results.push(last.clone());
                }
            }
            return activated;
        }
        report
    }

    /// Stage and rehearse a CLI binary update before replacing the known-good
    /// executable in place (OT-04.03).
    ///
    /// Takes a backup copy of `current_executable` (when it exists on disk),
    /// runs `stage_fn` to install/write the candidate binary, rehearses the
    /// candidate via [`Self::rehearse_staged_cli`] with live binary probing,
    /// and AUTOMATICALLY restores the known-good executable backup if
    /// rehearsal rejects the candidate.
    /// Create a unique, exclusively created backup snapshot of
    /// `current_executable` (never overwriting any pre-existing backup file)
    /// and preserve its file permissions.
    fn create_exclusive_backup(
        current_executable: &std::path::Path,
    ) -> Result<std::path::PathBuf, String> {
        use std::io::Write;
        use std::sync::atomic::{AtomicU64, Ordering};

        static BACKUP_SEQ: AtomicU64 = AtomicU64::new(0);

        let src_bytes = std::fs::read(current_executable).map_err(|e| {
            format!(
                "failed to read known-good CLI '{}': {e}",
                current_executable.display()
            )
        })?;
        let src_perms = std::fs::metadata(current_executable)
            .ok()
            .map(|m| m.permissions());
        let pid = std::process::id();
        let base_name = current_executable
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("cli");
        let parent = current_executable
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."));

        for _ in 0..1024 {
            let seq = BACKUP_SEQ.fetch_add(1, Ordering::Relaxed);
            let candidate = parent.join(format!("{base_name}.otto-known-good-{pid}-{seq}"));
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&candidate)
            {
                Ok(mut f) => {
                    if let Err(e) = f.write_all(&src_bytes).and_then(|()| f.sync_all()) {
                        drop(f);
                        let _ = std::fs::remove_file(&candidate);
                        return Err(format!(
                            "failed to write known-good CLI backup '{}': {e}",
                            candidate.display()
                        ));
                    }
                    drop(f);
                    if let Some(perms) = src_perms {
                        let _ = std::fs::set_permissions(&candidate, perms);
                    }
                    return Ok(candidate);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    return Err(format!(
                        "failed to snapshot known-good CLI '{}': {e}",
                        current_executable.display()
                    ));
                }
            }
        }
        Err(format!(
            "failed to allocate unique known-good backup for '{}'",
            current_executable.display()
        ))
    }

    pub fn stage_and_rehearse_cli_update<F>(
        &self,
        provider: RuntimeProvider,
        candidate_version: impl Into<String>,
        current_executable: &std::path::Path,
        stage_fn: F,
    ) -> Result<(RehearsalReport, bool), String>
    where
        F: FnOnce(&std::path::Path) -> Result<(), String>,
    {
        let backup_path = if current_executable.exists() {
            Some(Self::create_exclusive_backup(current_executable)?)
        } else {
            None
        };

        // Restore known-good bytes on staging or rehearsal failure. If restore
        // fails, NEVER delete the only backup — preserve it on disk and
        // propagate the error to the caller.
        let restore_backup = || -> Result<bool, String> {
            let Some(ref backup) = backup_path else {
                return Ok(false);
            };
            if !backup.exists() {
                return Err(format!(
                    "known-good CLI backup '{}' disappeared before restore",
                    backup.display()
                ));
            }
            std::fs::copy(backup, current_executable).map_err(|e| {
                format!(
                    "failed to restore known-good CLI '{}' from preserved backup '{}': {e}",
                    current_executable.display(),
                    backup.display()
                )
            })?;
            if let Ok(meta) = std::fs::metadata(backup) {
                let _ = std::fs::set_permissions(current_executable, meta.permissions());
            }
            let _ = std::fs::remove_file(backup);
            Ok(true)
        };

        if let Err(err) = stage_fn(current_executable) {
            return match restore_backup() {
                Ok(_) => Err(format!(
                    "CLI staging failed (known-good binary preserved): {err}"
                )),
                Err(rb_err) => Err(format!(
                    "CLI staging failed ({err}) AND rollback failed: {rb_err}"
                )),
            };
        }

        let report = self.rehearse_staged_cli(
            provider,
            candidate_version,
            current_executable.to_string_lossy().into_owned(),
            true,
            true,
        );
        if !report.passed() {
            let restored = restore_backup().map_err(|rb_err| {
                format!(
                    "CLI rehearsal rejected ({}) AND rollback failed: {rb_err}",
                    report.summary
                )
            })?;
            return Ok((report, restored));
        }

        if let Some(ref backup) = backup_path {
            if backup.exists() {
                let _ = std::fs::remove_file(backup);
            }
        }
        Ok((report, false))
    }

    /// Roll back `provider` to its previously active working adapter.
    pub fn rollback(&self, provider: RuntimeProvider) -> Result<ActiveAdapterRecord, String> {
        let mut slots = self.slots.write().unwrap_or_else(|e| e.into_inner());
        let Some(slot) = slots.get_mut(&provider) else {
            return Err(format!("no adapter registered for '{}'", provider.as_str()));
        };
        let Some(prev) = slot.previous.take() else {
            return Err(format!(
                "no previous adapter version available to roll back '{}'",
                provider.as_str()
            ));
        };
        let rolled_back_from = slot.active.as_ref().map(|a| a.version.clone());
        slot.active = Some(prev.clone());
        Ok(ActiveAdapterRecord {
            provider,
            version: prev.version,
            capabilities: prev.capabilities,
            activated_at: prev.activated_at,
            previous_version: rolled_back_from,
            receipt: prev.receipt,
        })
    }
}

impl DriverFactory for AdapterActivationGate {
    fn create(&self, provider: RuntimeProvider) -> Option<Box<dyn StructuredDriver>> {
        let builder = {
            let slots = self.slots.read().unwrap_or_else(|e| e.into_inner());
            slots
                .get(&provider)
                .and_then(|s| s.active.as_ref())
                .map(|a| Arc::clone(&a.build_driver))
        }?;
        Some(builder())
    }
}

impl DriverFactory for Arc<AdapterActivationGate> {
    fn create(&self, provider: RuntimeProvider) -> Option<Box<dyn StructuredDriver>> {
        (**self).create(provider)
    }
}

fn build_builtin_driver(provider: RuntimeProvider) -> Box<dyn StructuredDriver> {
    match provider {
        RuntimeProvider::Claude => Box::new(crate::claude::ClaudeDriver::new()),
        RuntimeProvider::Codex => Box::new(crate::codex::CodexDriver::with_program("codex")),
        RuntimeProvider::Gemini => Box::new(crate::acp::AcpDriver::gemini("gemini")),
        RuntimeProvider::Grok => Box::new(crate::acp::AcpDriver::grok()),
        RuntimeProvider::Agy => Box::new(crate::acp::AcpDriver::agy("agy")),
        RuntimeProvider::Opencode => Box::new(crate::acp::AcpDriver::opencode()),
        RuntimeProvider::Pi => Box::new(crate::pi::PiDriver::with_program("pi")),
        RuntimeProvider::Muse => Box::new(crate::acp::AcpDriver::muse("muse")),
    }
}

fn build_builtin_driver_with_program(
    provider: RuntimeProvider,
    program: &str,
) -> Box<dyn StructuredDriver> {
    match provider {
        RuntimeProvider::Claude => Box::new(crate::claude::ClaudeDriver::with_program(program)),
        RuntimeProvider::Codex => Box::new(crate::codex::CodexDriver::with_program(program)),
        RuntimeProvider::Gemini => Box::new(crate::acp::AcpDriver::gemini(program)),
        RuntimeProvider::Grok => Box::new(crate::acp::AcpDriver::new(
            RuntimeProvider::Grok,
            program,
            vec!["agent".into(), "stdio".into()],
        )),
        RuntimeProvider::Agy => Box::new(crate::acp::AcpDriver::agy(program)),
        RuntimeProvider::Opencode => Box::new(crate::acp::AcpDriver::new(
            RuntimeProvider::Opencode,
            program,
            vec!["acp".into()],
        )),
        RuntimeProvider::Pi => Box::new(crate::pi::PiDriver::with_program(program)),
        RuntimeProvider::Muse => Box::new(crate::acp::AcpDriver::muse(program)),
    }
}

/// Spawn a staged CLI candidate binary directly, feed the driver's handshake
/// and a probe turn over stdio, and validate every wire line emitted by the
/// staged binary (including interactive-question payloads) against the driver
/// and [`validate_question_payload`] (OT-04.03).
fn probe_staged_cli_binary(provider: RuntimeProvider, program: &str) -> FixtureResult {
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Command, Stdio};

    let fixture_id = format!("{}-live-cli-probe", provider.as_str());
    let mut driver = build_builtin_driver_with_program(provider, program);
    let ctx = LaunchContext {
        session_id: format!("rehearsal-live-{}", provider.as_str()),
        cwd: std::env::temp_dir().display().to_string(),
        model: None,
        resume: None,
        sandboxed: false,
        access_mode: otto_core::agent_runtime::RuntimeAccessMode::ApprovalRequired,
        mcp_servers: Vec::new(),
    };
    let spec = driver.launch(&ctx);
    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args)
        .args(&spec.tail_args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in &spec.env {
        cmd.env(k, v);
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return FixtureResult {
                fixture_id: fixture_id.clone(),
                capability: CapabilityId::HandshakeInit,
                required: true,
                passed: false,
                mismatches: vec![ContractMismatch {
                    step_index: 0,
                    fixture_id,
                    capability: CapabilityId::HandshakeInit,
                    mismatch_kind: MismatchKind::DriverError,
                    expected: format!("spawnable staged CLI '{program}'"),
                    observed: e.to_string(),
                    explanation: format!(
                        "Failed to launch staged CLI binary '{program}' for live rehearsal: {e}"
                    ),
                }],
                observed_events: 0,
                observed_writes: 0,
            };
        }
    };

    let mut mismatches = Vec::new();
    let mut observed_events = 0usize;
    let mut observed_writes = 0usize;
    let mut failed_cap = CapabilityId::HandshakeInit;

    let start_step = driver.start(&ctx);
    observed_events += start_step.events.len();
    observed_writes += start_step.writes.len();
    if let Some(mut stdin) = child.stdin.take() {
        for line in &start_step.writes {
            let _ = writeln!(stdin, "{line}");
        }
        let _ = stdin.flush();
        // Close stdin after writing handshake (or probe lines) so a scripted/test
        // binary exits cleanly after emitting its protocol response lines.
        drop(stdin);
    }

    let mut saw_ready = false;
    let mut saw_fatal = false;
    let mut lines_read = 0usize;
    if let Some(stdout) = child.stdout.take() {
        let reader = BufReader::new(stdout);
        for raw_line in reader.lines().take(64) {
            let Ok(line) = raw_line else {
                break;
            };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            lines_read += 1;
            // If the binary emits a question / elicitation frame, validate its
            // wire contract strictly before trusting activation.
            if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
                let is_question_frame = val.pointer("/request/tool_name").and_then(Value::as_str)
                    == Some("AskUserQuestion")
                    || val.get("method").and_then(Value::as_str)
                        == Some("item/tool/requestUserInput")
                    || val.get("method").and_then(Value::as_str)
                        == Some("mcpServer/elicitation/request")
                    || val.get("requestedSchema").is_some();
                if is_question_frame {
                    let contract = QuestionWireContract {
                        wire_format: QuestionWireFormat::Auto,
                        require_nonempty_prompt_id: true,
                        disallow_reserved_url_id: true,
                        require_valid_option_schema: true,
                        expected_action: None,
                        required_control_fields: Vec::new(),
                        required_answer_keys: Vec::new(),
                    };
                    let q_mismatches = validate_question_payload(
                        &fixture_id,
                        lines_read,
                        CapabilityId::InteractiveQuestions,
                        &val,
                        &contract,
                    );
                    if !q_mismatches.is_empty() {
                        failed_cap = CapabilityId::InteractiveQuestions;
                        mismatches.extend(q_mismatches);
                    }
                }
            }

            let step = driver.on_line(trimmed);
            observed_events += step.events.len();
            observed_writes += step.writes.len();
            for ev in &step.events {
                match ev {
                    DriverEvent::Ready { .. } => saw_ready = true,
                    DriverEvent::Fatal(f) => {
                        saw_fatal = true;
                        mismatches.push(ContractMismatch {
                            step_index: lines_read,
                            fixture_id: fixture_id.clone(),
                            capability: CapabilityId::HandshakeInit,
                            mismatch_kind: MismatchKind::DriverError,
                            expected: "clean handshake without fatal error".into(),
                            observed: f.message.clone(),
                            explanation: format!(
                                "Staged CLI '{program}' triggered fatal handshake error: {}",
                                f.message
                            ),
                        });
                    }
                    _ => {}
                }
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();

    if !saw_ready && !saw_fatal && mismatches.is_empty() {
        mismatches.push(ContractMismatch {
            step_index: lines_read,
            fixture_id: fixture_id.clone(),
            capability: CapabilityId::HandshakeInit,
            mismatch_kind: MismatchKind::MissingExpectedEvent,
            expected: "DriverEvent::Ready from staged CLI handshake".into(),
            observed: format!("{lines_read} stdout line(s), no Ready event"),
            explanation: format!(
                "Staged CLI binary '{program}' did not complete the protocol handshake."
            ),
        });
    }

    FixtureResult {
        fixture_id,
        capability: if mismatches.is_empty() {
            CapabilityId::HandshakeInit
        } else {
            failed_cap
        },
        required: true,
        passed: mismatches.is_empty(),
        mismatches,
        observed_events,
        observed_writes,
    }
}

/// Canonical stored interaction fixtures for Otto's built-in structured providers,
/// covering all 6 [`CapabilityId`]s.
pub fn builtin_fixtures_for(provider: RuntimeProvider) -> Vec<ProviderInteractionFixture> {
    match provider {
        RuntimeProvider::Claude => claude_builtin_fixtures(),
        RuntimeProvider::Codex => codex_builtin_fixtures(),
        RuntimeProvider::Gemini
        | RuntimeProvider::Agy
        | RuntimeProvider::Grok
        | RuntimeProvider::Opencode
        | RuntimeProvider::Muse => acp_builtin_fixtures(provider),
        RuntimeProvider::Pi => Vec::new(),
    }
}

fn claude_builtin_fixtures() -> Vec<ProviderInteractionFixture> {
    let launch = FixtureLaunch {
        session_id: "rehearsal-claude".into(),
        cwd: "/workspace".into(),
        model: Some("claude-sonnet-4".into()),
        ..FixtureLaunch::default()
    };
    let ready_steps = || -> Vec<FixtureStep> {
        vec![
            FixtureStep::Start {
                expect_writes_min: 1,
                expect_write_contains: vec!["initialize".into()],
            },
            FixtureStep::ReceiveLines {
                lines: vec![
                    r#"{"type":"control_response","response":{"subtype":"success","request_id":"{{init_request_id}}","response":{}}}"#.into(),
                    r#"{"type":"system","subtype":"init","session_id":"claude-sess-1","model":"claude-sonnet-4"}"#.into(),
                ],
                streaming: false,
                expectations: vec![
                    EventExpectation::Ready {
                        require_native_thread_id: true,
                        expected_model: Some("claude-sonnet-4".into()),
                    },
                    EventExpectation::NoFatalError,
                ],
            },
        ]
    };

    let mut f_stream = ready_steps();
    f_stream.push(FixtureStep::SendPrompt {
        turn_id: "t1".into(),
        req: RuntimePromptReq::of("Say hello"),
        expect_write_contains: vec!["Say hello".into()],
    });
    f_stream.push(FixtureStep::ReceiveLines {
        lines: vec![
            r#"{"type":"stream_event","uuid":"s1","event":{"type":"message_start","message":{"id":"m1"}}}"#.into(),
            r#"{"type":"stream_event","uuid":"s2","event":{"type":"content_block_start","index":0,"content_block":{"type":"text"}}}"#.into(),
            r#"{"type":"stream_event","uuid":"s3","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hello from Claude"}}}"#.into(),
            r#"{"type":"result","uuid":"s4","subtype":"success"}"#.into(),
        ],
        streaming: true,
        expectations: vec![
            EventExpectation::TextDeltaOrMessage {
                contains: Some("Hello from Claude".into()),
            },
            EventExpectation::Terminal {
                status: TurnTerminalStatus::Completed,
            },
            EventExpectation::NoFatalError,
        ],
    });

    let mut f_approval = ready_steps();
    f_approval.push(FixtureStep::SendPrompt {
        turn_id: "t1".into(),
        req: RuntimePromptReq::of("List files"),
        expect_write_contains: vec!["List files".into()],
    });
    f_approval.push(FixtureStep::ReceiveLines {
        lines: vec![
            r#"{"type":"control_request","request_id":"perm-1","request":{"subtype":"can_use_tool","tool_name":"Bash","tool_use_id":"tu-1","input":{"command":"ls -la"}}}"#.into(),
        ],
        streaming: false,
        expectations: vec![
            EventExpectation::ApprovalRequest {
                request_id: Some("claude-perm-1".into()),
                min_options: 2,
            },
            EventExpectation::NoFatalError,
        ],
    });
    f_approval.push(FixtureStep::RespondApproval {
        request_id: "{{last_approval_id}}".into(),
        decision: ApprovalDecision::Accept,
        expect_write_contains: vec!["perm-1".into(), "allow".into()],
    });

    let mut f_question = ready_steps();
    f_question.push(FixtureStep::SendPrompt {
        turn_id: "t1".into(),
        req: RuntimePromptReq::of("Ask targets"),
        expect_write_contains: vec!["Ask targets".into()],
    });
    f_question.push(FixtureStep::ReceiveLines {
        lines: vec![
            r#"{"type":"control_request","request_id":"q-raw","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","tool_use_id":"tu-q","input":{"questions":[{"header":"Targets","question":"Which targets?","multiSelect":true,"options":[{"label":"A"},{"label":"B"}]}]}}}"#.into(),
        ],
        streaming: false,
        expectations: vec![
            EventExpectation::InteractiveQuestion {
                request_id: Some("claude-q-raw".into()),
                min_questions: 1,
                require_nonempty_ids: true,
                required_option_values: vec!["A".into(), "B".into()],
                require_for_person: None,
            },
            EventExpectation::NoFatalError,
        ],
    });
    f_question.push(FixtureStep::RespondQuestion {
        request_id: "{{last_question_id}}".into(),
        answers: vec![QuestionAnswer::Multi {
            question_id: "Which targets?".into(),
            values: vec!["A".into(), "B".into()],
        }],
        expect_write_json_paths: vec![
            JsonFieldExpectation::equals("type", json!("control_response")),
            JsonFieldExpectation::equals("response.subtype", json!("success")),
            JsonFieldExpectation::equals("response.request_id", json!("q-raw")),
            JsonFieldExpectation::equals(
                "response.response.updatedInput.answers.Which targets?",
                json!("A, B"),
            ),
        ],
        expect_write_contains: Vec::new(),
        question_contract: Some(QuestionWireContract {
            wire_format: QuestionWireFormat::AnswerEnvelope,
            require_nonempty_prompt_id: true,
            disallow_reserved_url_id: true,
            require_valid_option_schema: true,
            expected_action: Some("success".into()),
            required_control_fields: vec![
                "type".into(),
                "response.subtype".into(),
                "response.request_id".into(),
                "response.response.updatedInput".into(),
            ],
            required_answer_keys: vec!["Which targets?".into()],
        }),
    });

    let mut f_cancel = ready_steps();
    f_cancel.push(FixtureStep::SendPrompt {
        turn_id: "t1".into(),
        req: RuntimePromptReq::of("Long work"),
        expect_write_contains: vec!["Long work".into()],
    });
    f_cancel.push(FixtureStep::Interrupt {
        expect_write_contains: vec!["interrupt".into()],
        expect_signal: false,
    });
    f_cancel.push(FixtureStep::ReceiveLines {
        lines: vec![
            r#"{"type":"result","subtype":"success","terminal_reason":"aborted_streaming"}"#.into(),
        ],
        streaming: false,
        expectations: vec![
            EventExpectation::Terminal {
                status: TurnTerminalStatus::Interrupted,
            },
            EventExpectation::NoFatalError,
        ],
    });

    let mut f_err_usage = ready_steps();
    f_err_usage.push(FixtureStep::SendPrompt {
        turn_id: "t1".into(),
        req: RuntimePromptReq::of("Trigger error"),
        expect_write_contains: vec!["Trigger error".into()],
    });
    f_err_usage.push(FixtureStep::ReceiveLines {
        lines: vec![
            r#"{"type":"result","subtype":"error_during_execution","is_error":true,"errors":["rate limit exceeded"],"total_cost_usd":0.02,"usage":{"input_tokens":120,"output_tokens":45}}"#.into(),
        ],
        streaming: false,
        expectations: vec![
            EventExpectation::Usage {
                min_input_tokens: Some(120),
                min_output_tokens: Some(45),
            },
            EventExpectation::Error {
                class: Some("provider_error".into()),
                contains: Some("rate limit exceeded".into()),
            },
            EventExpectation::Terminal {
                status: TurnTerminalStatus::Failed,
            },
        ],
    });

    vec![
        ProviderInteractionFixture {
            id: "claude-handshake-init".into(),
            provider: RuntimeProvider::Claude,
            capability: CapabilityId::HandshakeInit,
            description: "Claude initialize control handshake and system init session ID".into(),
            required: true,
            launch: launch.clone(),
            steps: ready_steps(),
        },
        ProviderInteractionFixture {
            id: "claude-streaming-turn-delta".into(),
            provider: RuntimeProvider::Claude,
            capability: CapabilityId::StreamingTurnDelta,
            description: "Claude streaming text delta and clean turn completion".into(),
            required: true,
            launch: launch.clone(),
            steps: f_stream,
        },
        ProviderInteractionFixture {
            id: "claude-tool-call-approval".into(),
            provider: RuntimeProvider::Claude,
            capability: CapabilityId::ToolCallApproval,
            description: "Claude can_use_tool approval request and allow response".into(),
            required: true,
            launch: launch.clone(),
            steps: f_approval,
        },
        ProviderInteractionFixture {
            id: "claude-interactive-questions".into(),
            provider: RuntimeProvider::Claude,
            capability: CapabilityId::InteractiveQuestions,
            description: "Claude AskUserQuestion multi-select prompt and updatedInput response"
                .into(),
            required: true,
            launch: launch.clone(),
            steps: f_question,
        },
        ProviderInteractionFixture {
            id: "claude-cancellation".into(),
            provider: RuntimeProvider::Claude,
            capability: CapabilityId::Cancellation,
            description: "Claude interrupt control request and aborted_streaming settlement".into(),
            required: true,
            launch: launch.clone(),
            steps: f_cancel,
        },
        ProviderInteractionFixture {
            id: "claude-error-usage-framing".into(),
            provider: RuntimeProvider::Claude,
            capability: CapabilityId::ErrorUsageFraming,
            description: "Claude error_during_execution failure and token usage framing".into(),
            required: true,
            launch,
            steps: f_err_usage,
        },
    ]
}

fn codex_builtin_fixtures() -> Vec<ProviderInteractionFixture> {
    let launch = FixtureLaunch {
        session_id: "rehearsal-codex".into(),
        cwd: "/workspace".into(),
        model: Some("gpt-5".into()),
        ..FixtureLaunch::default()
    };
    let ready_steps = || -> Vec<FixtureStep> {
        vec![
            FixtureStep::Start {
                expect_writes_min: 1,
                expect_write_contains: vec!["initialize".into()],
            },
            FixtureStep::ReceiveLines {
                lines: vec![
                    r#"{"id":{{last_rpc_id}},"result":{"userAgent":"otto/rehearsal"}}"#.into(),
                ],
                streaming: false,
                expectations: vec![EventExpectation::NoFatalError],
            },
            FixtureStep::ReceiveLines {
                lines: vec![
                    r#"{"id":{{last_rpc_id}},"result":{"thread":{"id":"th1"},"model":"gpt-5"}}"#
                        .into(),
                ],
                streaming: false,
                expectations: vec![
                    EventExpectation::Ready {
                        require_native_thread_id: true,
                        expected_model: Some("gpt-5".into()),
                    },
                    EventExpectation::NoFatalError,
                ],
            },
        ]
    };

    let start_turn = |steps: &mut Vec<FixtureStep>, text: &str| {
        steps.push(FixtureStep::SendPrompt {
            turn_id: "t1".into(),
            req: RuntimePromptReq::of(text),
            expect_write_contains: vec!["turn/start".into()],
        });
        steps.push(FixtureStep::ReceiveLines {
            lines: vec![
                r#"{"id":{{last_rpc_id}},"result":{"turn":{"id":"ct1","items":[],"status":"inProgress"}}}"#.into(),
            ],
            streaming: false,
            expectations: vec![EventExpectation::NoFatalError],
        });
    };

    let mut f_stream = ready_steps();
    start_turn(&mut f_stream, "Say hello");
    f_stream.push(FixtureStep::ReceiveLines {
        lines: vec![
            r#"{"method":"item/started","params":{"threadId":"th1","turnId":"ct1","item":{"type":"agentMessage","id":"a1","text":""}}}"#.into(),
            r#"{"method":"item/agentMessage/delta","params":{"threadId":"th1","turnId":"ct1","itemId":"a1","delta":"Hello from Codex"}}"#.into(),
            r#"{"method":"turn/completed","params":{"threadId":"th1","turn":{"id":"ct1","status":"completed"}}}"#.into(),
        ],
        streaming: true,
        expectations: vec![
            EventExpectation::TextDeltaOrMessage {
                contains: Some("Hello from Codex".into()),
            },
            EventExpectation::Terminal {
                status: TurnTerminalStatus::Completed,
            },
            EventExpectation::NoFatalError,
        ],
    });

    let mut f_approval = ready_steps();
    start_turn(&mut f_approval, "Run cleanup");
    f_approval.push(FixtureStep::ReceiveLines {
        lines: vec![
            r#"{"id":7,"method":"item/commandExecution/requestApproval","params":{"threadId":"th1","turnId":"ct1","itemId":"c1","startedAtMs":0,"command":"rm -rf build","reason":"cleanup"}}"#.into(),
        ],
        streaming: false,
        expectations: vec![
            EventExpectation::ApprovalRequest {
                request_id: None,
                min_options: 2,
            },
            EventExpectation::NoFatalError,
        ],
    });
    f_approval.push(FixtureStep::RespondApproval {
        request_id: "{{last_approval_id}}".into(),
        decision: ApprovalDecision::Accept,
        expect_write_contains: vec!["accept".into()],
    });

    let mut f_question = ready_steps();
    start_turn(&mut f_question, "Choose option");
    f_question.push(FixtureStep::ReceiveLines {
        lines: vec![
            r#"{"id":"native-7","method":"item/tool/requestUserInput","params":{"questions":[{"id":"q_raw","header":"Choice","question":"Choose?","options":[{"label":"A","description":"First"}]}]}}"#.into(),
        ],
        streaming: false,
        expectations: vec![
            EventExpectation::InteractiveQuestion {
                request_id: None,
                min_questions: 1,
                require_nonempty_ids: true,
                required_option_values: vec!["A".into()],
                require_for_person: None,
            },
            EventExpectation::NoFatalError,
        ],
    });
    f_question.push(FixtureStep::RespondQuestion {
        request_id: "{{last_question_id}}".into(),
        answers: vec![QuestionAnswer::Text {
            question_id: "q_raw".into(),
            text: "Custom".into(),
        }],
        expect_write_json_paths: vec![
            JsonFieldExpectation::equals("id", json!("native-7")),
            JsonFieldExpectation::equals("result.answers.q_raw.answers", json!(["Custom"])),
        ],
        expect_write_contains: Vec::new(),
        question_contract: Some(QuestionWireContract {
            wire_format: QuestionWireFormat::AnswerEnvelope,
            require_nonempty_prompt_id: true,
            disallow_reserved_url_id: true,
            require_valid_option_schema: true,
            expected_action: None,
            required_control_fields: vec!["id".into(), "result.answers".into()],
            required_answer_keys: vec!["q_raw".into()],
        }),
    });

    let mut f_cancel = ready_steps();
    start_turn(&mut f_cancel, "Long job");
    f_cancel.push(FixtureStep::Interrupt {
        expect_write_contains: vec!["turn/interrupt".into()],
        expect_signal: false,
    });
    f_cancel.push(FixtureStep::ReceiveLines {
        lines: vec![
            r#"{"method":"turn/completed","params":{"threadId":"th1","turn":{"id":"ct1","status":"interrupted"}}}"#.into(),
        ],
        streaming: false,
        expectations: vec![
            EventExpectation::Terminal {
                status: TurnTerminalStatus::Interrupted,
            },
            EventExpectation::NoFatalError,
        ],
    });

    let mut f_err_usage = ready_steps();
    start_turn(&mut f_err_usage, "Usage and error");
    f_err_usage.push(FixtureStep::ReceiveLines {
        lines: vec![
            r#"{"method":"thread/tokenUsage/updated","params":{"threadId":"th1","turnId":"ct1","tokenUsage":{"last":{"inputTokens":210,"outputTokens":60}}}}"#.into(),
            r#"{"method":"error","params":{"threadId":"th1","turnId":"ct1","willRetry":false,"error":{"message":"upstream timeout","code":-32000}}}"#.into(),
            r#"{"method":"turn/completed","params":{"threadId":"th1","turn":{"id":"ct1","status":"failed"}}}"#.into(),
        ],
        streaming: false,
        expectations: vec![
            EventExpectation::Usage {
                min_input_tokens: Some(210),
                min_output_tokens: Some(60),
            },
            EventExpectation::Error {
                class: Some("provider_error".into()),
                contains: Some("upstream timeout".into()),
            },
            EventExpectation::Terminal {
                status: TurnTerminalStatus::Failed,
            },
        ],
    });

    vec![
        ProviderInteractionFixture {
            id: "codex-handshake-init".into(),
            provider: RuntimeProvider::Codex,
            capability: CapabilityId::HandshakeInit,
            description: "Codex initialize + thread/start handshake".into(),
            required: true,
            launch: launch.clone(),
            steps: ready_steps(),
        },
        ProviderInteractionFixture {
            id: "codex-streaming-turn-delta".into(),
            provider: RuntimeProvider::Codex,
            capability: CapabilityId::StreamingTurnDelta,
            description: "Codex agentMessage delta stream and turn/completed".into(),
            required: true,
            launch: launch.clone(),
            steps: f_stream,
        },
        ProviderInteractionFixture {
            id: "codex-tool-call-approval".into(),
            provider: RuntimeProvider::Codex,
            capability: CapabilityId::ToolCallApproval,
            description: "Codex commandExecution approval request and decision".into(),
            required: true,
            launch: launch.clone(),
            steps: f_approval,
        },
        ProviderInteractionFixture {
            id: "codex-interactive-questions".into(),
            provider: RuntimeProvider::Codex,
            capability: CapabilityId::InteractiveQuestions,
            description: "Codex requestUserInput prompt and answers wire contract".into(),
            required: true,
            launch: launch.clone(),
            steps: f_question,
        },
        ProviderInteractionFixture {
            id: "codex-cancellation".into(),
            provider: RuntimeProvider::Codex,
            capability: CapabilityId::Cancellation,
            description: "Codex turn/interrupt and interrupted turn/completed".into(),
            required: true,
            launch: launch.clone(),
            steps: f_cancel,
        },
        ProviderInteractionFixture {
            id: "codex-error-usage-framing".into(),
            provider: RuntimeProvider::Codex,
            capability: CapabilityId::ErrorUsageFraming,
            description: "Codex tokenUsage update and non-retrying error framing".into(),
            required: true,
            launch,
            steps: f_err_usage,
        },
    ]
}

fn acp_builtin_fixtures(provider: RuntimeProvider) -> Vec<ProviderInteractionFixture> {
    let slug = provider.as_str();
    let launch = FixtureLaunch {
        session_id: format!("rehearsal-{slug}"),
        cwd: "/workspace".into(),
        ..FixtureLaunch::default()
    };
    let ready_steps = || -> Vec<FixtureStep> {
        vec![
            FixtureStep::Start {
                expect_writes_min: 1,
                expect_write_contains: vec!["initialize".into()],
            },
            FixtureStep::ReceiveLines {
                lines: vec![
                    r#"{"jsonrpc":"2.0","id":{{last_rpc_id}},"result":{"protocolVersion":1}}"#
                        .into(),
                ],
                streaming: false,
                expectations: vec![EventExpectation::NoFatalError],
            },
            FixtureStep::ReceiveLines {
                lines: vec![
                    r#"{"jsonrpc":"2.0","id":{{last_rpc_id}},"result":{"sessionId":"s1"}}"#.into(),
                ],
                streaming: false,
                expectations: vec![
                    EventExpectation::Ready {
                        require_native_thread_id: true,
                        expected_model: None,
                    },
                    EventExpectation::NoFatalError,
                ],
            },
        ]
    };

    let mut f_stream = ready_steps();
    f_stream.push(FixtureStep::SendPrompt {
        turn_id: "t1".into(),
        req: RuntimePromptReq::of("Hello ACP"),
        expect_write_contains: vec!["session/prompt".into()],
    });
    f_stream.push(FixtureStep::ReceiveLines {
        lines: vec![
            r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Hello from ACP"}}}}"#.into(),
            r#"{"jsonrpc":"2.0","id":{{last_rpc_id}},"result":{"stopReason":"end_turn"}}"#.into(),
        ],
        streaming: true,
        expectations: vec![
            EventExpectation::TextDeltaOrMessage {
                contains: Some("Hello from ACP".into()),
            },
            EventExpectation::Terminal {
                status: TurnTerminalStatus::Completed,
            },
            EventExpectation::NoFatalError,
        ],
    });

    let mut f_approval = ready_steps();
    f_approval.push(FixtureStep::SendPrompt {
        turn_id: "t1".into(),
        req: RuntimePromptReq::of("Run command"),
        expect_write_contains: vec!["session/prompt".into()],
    });
    f_approval.push(FixtureStep::ReceiveLines {
        lines: vec![
            r#"{"jsonrpc":"2.0","id":"p7","method":"session/request_permission","params":{"sessionId":"s1","toolCall":{"toolCallId":"c1","kind":"execute","title":"ls"},"options":[{"optionId":"a1","name":"Allow","kind":"allow_once"},{"optionId":"r1","name":"Deny","kind":"reject_once"}]}}"#.into(),
        ],
        streaming: false,
        expectations: vec![
            EventExpectation::ApprovalRequest {
                request_id: Some("acp-p7".into()),
                min_options: 2,
            },
            EventExpectation::NoFatalError,
        ],
    });
    f_approval.push(FixtureStep::RespondApproval {
        request_id: "{{last_approval_id}}".into(),
        decision: ApprovalDecision::Accept,
        expect_write_contains: vec!["a1".into()],
    });

    let mut f_question = ready_steps();
    f_question.push(FixtureStep::SendPrompt {
        turn_id: "t1".into(),
        req: RuntimePromptReq::of("Choose strategy"),
        expect_write_contains: vec!["session/prompt".into()],
    });
    f_question.push(FixtureStep::ReceiveLines {
        lines: vec![
            r#"{"jsonrpc":"2.0","id":7,"method":"elicitation/create","params":{"sessionId":"s1","mode":"form","message":"Choose","requestedSchema":{"type":"object","properties":{"strategy":{"type":"string","oneOf":[{"const":"safe_v1","title":"Safe"}]}},"required":["strategy"]}}}"#.into(),
        ],
        streaming: false,
        expectations: vec![
            EventExpectation::InteractiveQuestion {
                request_id: Some("acp-question-7".into()),
                min_questions: 1,
                require_nonempty_ids: true,
                required_option_values: vec!["safe_v1".into()],
                require_for_person: Some(true),
            },
            EventExpectation::NoFatalError,
        ],
    });
    f_question.push(FixtureStep::RespondQuestion {
        request_id: "{{last_question_id}}".into(),
        answers: vec![QuestionAnswer::Single {
            question_id: "strategy".into(),
            value: "safe_v1".into(),
        }],
        expect_write_json_paths: vec![
            JsonFieldExpectation::equals("jsonrpc", json!("2.0")),
            JsonFieldExpectation::equals("id", json!(7)),
            JsonFieldExpectation::equals("result.action", json!("accept")),
            JsonFieldExpectation::equals("result.content.strategy", json!("safe_v1")),
        ],
        expect_write_contains: Vec::new(),
        question_contract: Some(QuestionWireContract {
            wire_format: QuestionWireFormat::AnswerEnvelope,
            require_nonempty_prompt_id: true,
            disallow_reserved_url_id: true,
            require_valid_option_schema: true,
            expected_action: Some("accept".into()),
            required_control_fields: vec![
                "jsonrpc".into(),
                "id".into(),
                "result.action".into(),
                "result.content".into(),
            ],
            required_answer_keys: vec!["strategy".into()],
        }),
    });

    let mut f_cancel = ready_steps();
    f_cancel.push(FixtureStep::SendPrompt {
        turn_id: "t1".into(),
        req: RuntimePromptReq::of("Long ACP work"),
        expect_write_contains: vec!["session/prompt".into()],
    });
    f_cancel.push(FixtureStep::Interrupt {
        expect_write_contains: vec!["session/cancel".into()],
        expect_signal: false,
    });
    f_cancel.push(FixtureStep::ReceiveLines {
        lines: vec![
            r#"{"jsonrpc":"2.0","id":{{last_rpc_id}},"result":{"stopReason":"cancelled"}}"#.into(),
        ],
        streaming: false,
        expectations: vec![
            EventExpectation::Terminal {
                status: TurnTerminalStatus::Interrupted,
            },
            EventExpectation::NoFatalError,
        ],
    });

    let mut f_err_usage = ready_steps();
    f_err_usage.push(FixtureStep::SendPrompt {
        turn_id: "t1".into(),
        req: RuntimePromptReq::of("Usage and error"),
        expect_write_contains: vec!["session/prompt".into()],
    });
    f_err_usage.push(FixtureStep::ReceiveLines {
        lines: vec![
            r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"usage_update","used":500,"size":4000,"cost":{"amount":0.05,"currency":"USD"}}}}"#.into(),
            r#"{"jsonrpc":"2.0","id":{{last_rpc_id}},"error":{"code":-32001,"message":"quota exceeded"}}"#.into(),
        ],
        streaming: false,
        expectations: vec![
            EventExpectation::ContextUsage {
                min_used_tokens: Some(500),
            },
            EventExpectation::Error {
                class: None,
                contains: Some("quota exceeded".into()),
            },
            EventExpectation::Terminal {
                status: TurnTerminalStatus::Failed,
            },
        ],
    });

    vec![
        ProviderInteractionFixture {
            id: format!("{slug}-handshake-init"),
            provider,
            capability: CapabilityId::HandshakeInit,
            description: format!("ACP ({slug}) initialize + session/new handshake"),
            required: true,
            launch: launch.clone(),
            steps: ready_steps(),
        },
        ProviderInteractionFixture {
            id: format!("{slug}-streaming-turn-delta"),
            provider,
            capability: CapabilityId::StreamingTurnDelta,
            description: format!("ACP ({slug}) agent_message_chunk stream and end_turn"),
            required: true,
            launch: launch.clone(),
            steps: f_stream,
        },
        ProviderInteractionFixture {
            id: format!("{slug}-tool-call-approval"),
            provider,
            capability: CapabilityId::ToolCallApproval,
            description: format!("ACP ({slug}) session/request_permission approval round-trip"),
            required: true,
            launch: launch.clone(),
            steps: f_approval,
        },
        ProviderInteractionFixture {
            id: format!("{slug}-interactive-questions"),
            provider,
            capability: CapabilityId::InteractiveQuestions,
            description: format!("ACP ({slug}) elicitation/create form prompt and response"),
            required: true,
            launch: launch.clone(),
            steps: f_question,
        },
        ProviderInteractionFixture {
            id: format!("{slug}-cancellation"),
            provider,
            capability: CapabilityId::Cancellation,
            description: format!("ACP ({slug}) session/cancel interrupt and cancelled stopReason"),
            required: true,
            launch: launch.clone(),
            steps: f_cancel,
        },
        ProviderInteractionFixture {
            id: format!("{slug}-error-usage-framing"),
            provider,
            capability: CapabilityId::ErrorUsageFraming,
            description: format!("ACP ({slug}) usage_update and JSON-RPC error framing"),
            required: true,
            launch,
            steps: f_err_usage,
        },
    ]
}

#[cfg(test)]
#[path = "rehearsal_tests.rs"]
mod tests;
