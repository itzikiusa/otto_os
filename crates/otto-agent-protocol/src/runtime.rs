//! [`AgentRuntime`]: the registry of runtime sessions, each owning at most one
//! child process, its driver, its replay ring and its entity projection.
//!
//! Ported from T3 Code's orchestration layer (MIT, Copyright (c) 2026 T3 Tools
//! Inc.): provider events become sequenced entity upserts
//! (`ProviderEventIngestor`), a failed terminal becomes an `error` turn item,
//! a reconnect gets the events since its sequence or — past 128 events /
//! 1 MiB — a snapshot (`ThreadStream.ts`), and on restart open turns are
//! cancelled and pending requests expire as not resumable
//! (`ProviderRuntimeRecoveryService.reconcileProjection`).
//!
//! Locking: one `std::sync::Mutex<State>` per session, never held across an
//! `.await`. Sequencing, the ring, the projection, WS publish and enqueueing
//! the persistence op all happen under it, so they agree on order; DB writes
//! run on a per-session persister task fed in that order.

pub mod account_governance;
mod admission;
mod archive;
mod attachments;
mod attention;
mod auto_close;
mod child_question;
mod children;
mod client_calls;
mod context_usage;
pub mod council;
mod delegation;
mod digest;
mod drain;
mod family;
pub use secret_request::{answer_secret_request, pending_secret_requests};
mod descendants;
mod fresh;
mod handoff;
pub mod handoff_transfer;
pub use account_governance::{
    attribute_native_login_failure, compare_account_quotas, diff_native_profile_overrides,
    evaluate_account_health_probes, evaluate_fallback_billing, evaluate_workspace_account_pin,
    identify_affected_jobs, migrate_jobs_and_retire_account, record_quota_probe,
    rename_account_display_name, report_adapter_executable, report_all_adapter_executables,
    report_configured_adapter_executable, resolve_account_by_alias, AccountBoundJob,
    AccountGovernanceState, AccountGovernanceStore, AccountHealthComposite, AccountLifecycleStatus,
    AccountPinVerdict, AccountProbeReport, AccountProfileEntry, AccountQuotaComparisonRow,
    AccountQuotaSnapshot, AccountRetirementError, AccountRetirementReceipt,
    AdapterExecutableReport, AffectedJobEntry, AliasRenameResult, BillingArrangement,
    BillingBoundarySeverity, CatalogProbeResult, CatalogProbeStatus, ConfiguredAdapterEntry,
    ExecutableResolutionSource, FallbackBillingFlag, FallbackBillingProfile, JobImpactSeverity,
    JobKind, JobMigrationRecord, LoginFailureCategory, NativeLoginFailureRecord,
    ProfileChangeAction, ProfileChangeImpactReport, ProfileNonSecretSettings,
    ProfileOverrideReport, ProfileSettingOverride, ProviderAccountAliasRecord, QuotaFreshness,
    SignInProbeResult, SignInProbeStatus, WorkspaceAccountDecision, WorkspaceAccountPinPolicy,
};
pub use fresh::{SwitchPreviewReq, SwitchPreviewResp, SwitchTransferOptions};
pub use handoff::{
    build_with_options as build_handoff_with_options, destination_allowance, estimate_tokens,
    estimate_tokens_for_destination, estimate_tokens_with_bpe_or_fallback,
    estimate_tokens_with_tokenizer, model_context_window, model_supports_vision,
    pinned_decisions_from_meta, resolve_destination_tokenizer, BlockedImageReattach, BpeVocabulary,
    DestinationAllowance, DestinationTarget, DestinationTokenizer, HandoffBudgetReport,
    HandoffOptions, HandoffPlan, OmittedPinnedDecision, OmittedTurnPreview, PinnedDecision,
    PinnedOverflowPolicy, ReattachedImageRef, TokenizerEstimate, TurnImageRef,
    BUDGET_TOKENS as DEFAULT_HANDOFF_BUDGET_TOKENS, DEFAULT_CONTEXT_WINDOW_TOKENS,
    HANDOFF_WINDOW_DIVISOR, MAX_HANDOFF_TOKENS, MAX_OUTPUT_HEADROOM_TOKENS, MIN_HANDOFF_TOKENS,
};
pub use handoff_transfer::{
    export_conversation_history, preview_account_handoff, trace_account_lineage,
    AccountHandoffPreview, AccountHandoffPreviewRequest, AccountHistorySegment, AccountHop,
    AccountHopKind, AccountIdentity, AccountLineageTrace, ExportedAccountLabel,
    ExportedConversationHistory, ExportedTurnRecord,
};
mod held_adopt;
pub use held_adopt::Adopted;
mod held_proc;
mod keep_awake;
mod loop_guard;
mod mask;
mod mcp_reload;
mod outcome;
mod paging;
mod peers;
mod persister;
mod projection;
mod prompt_submission;
mod provider_lists;
pub mod provider_negotiation;
pub use provider_negotiation::{
    apply_in_place_ack, apply_reasoning_acknowledgement, compare_subagent_tool_availability,
    compare_time_to_first_useful_response, confirm_effort_mapping, detect_removed_scheduled_model,
    mark_reasoning_unacknowledged, propose_effort_mapping, record_reasoning_request,
    request_in_place_change, suggest_equivalent_models, CatalogModelDescriptor,
    ConfiguredProviderSlot, DisqualifiedModelCandidate, EffortMappingDirection,
    EffortMappingOutcome, EffortMappingProposal, EquivalentModelReport, EquivalentModelSuggestion,
    FirstUsefulResponseSample, InPlaceAdapterAck, InPlaceChangeOutcome, InPlaceChangeRequest,
    InPlaceSessionState, ModelModality, ModelTier, PendingInPlaceChange, ProviderLatencySummary,
    ProviderToolSurface, ReasoningAckRecord, ReasoningAckStatus, ResponseSampleOutcome,
    ScheduledModelBinding, ScheduledModelLaunchCheck, ScheduledModelStatus,
    SubagentToolCandidateReport, SubagentToolComparisonReport, SubagentToolRequirements,
};
pub mod rehearsal;
mod steer;
use steer::steer_turn;
mod step_apply;
use step_apply::apply_step_opts;
#[cfg(test)]
use step_apply::provider_ready;
use step_apply::{apply_step, apply_step_with_activity};
mod recovery;
mod reopen;
mod request_ids;
mod retention;
mod secret_request;
mod selection;
mod swarm_resume;
pub mod switch_controls;
mod task_stop;
mod unattended;
mod usage_hook;
mod workspace_text;
mod worktree_writers;
pub use admission::{HANDSHAKE_TIMEOUT, MAX_QUEUED_BYTES, MAX_QUEUED_PROMPTS};
pub use archive::settle_archived_entity_json;
use attachments::DecodedAttachment;
pub use loop_guard::{
    paused_error, paused_notice, paused_queued, AGENT_HOPS_MAX, PAUSED_ERROR, PAUSED_NOTICE,
    PAUSED_QUEUED,
};
use persister::{channel as persist_channel, persister, PersistOp, PersistSender};
pub use rehearsal::{
    builtin_fixtures_for, validate_question_payload, ActiveAdapterRecord, AdapterActivationGate,
    AdapterCandidate, CapabilityId, ContractMismatch, DriverBuilder, EventExpectation,
    FixtureLaunch, FixtureResult, FixtureStep, JsonFieldExpectation, MismatchKind,
    ProviderInteractionFixture, QuestionWireContract, QuestionWireFormat, RehearsalOutcome,
    RehearsalReceipt, RehearsalReport, UpgradeRehearsalRunner,
};
use request_ids::RequestIds;
pub use retention::{retain_stamp, RETAIN_UNTIL_KEY};
pub use selection::check_effort;
pub use switch_controls::{
    evaluate_provider_switch_controls, extract_control_requirements, known_adapter_profiles,
    ControlKind, ControlRequirement, ControlSupport, McpDeliverySupport,
    PreservedConversationState, ProviderCapabilities, ProviderSwitchCheck, ProviderSwitchConflict,
    ProviderSwitchOutcome, UnmetControl, PROVIDER_SWITCH_CONFLICT_CODE, REQUIRED_CONTROLS_META_KEY,
};
pub use task_stop::{TaskStopAllResp, TaskStopEntry, TaskStopOutcome, TaskStopResp};
pub use unattended::{
    Ended, SettledTurn, TurnOpts, AUTO_TURN_GRACE, BACKGROUND_LIMIT, RESUME_REFUSED,
};
pub use worktree_writers::{
    competing_writers_notice, delegated_worktree_notice, delegated_worktree_task_context,
    detect_competing_writers, is_writable_session, resolve_worktree_identity, CompetingWriter,
    CompetingWriterPolicy, CompetingWritersReport, DelegatedPeerOutcome,
    DelegatedWorktreeProvisionResult, DelegatedWorktreeProvisioner, DelegatedWorktreeRecord,
    DelegatedWorktreeRequest, WorktreeIdentity, WorktreeProvisionFallbackCode,
    COMPETING_WRITERS_META_KEY, COMPETING_WRITER_POLICY_META_KEY, DELEGATED_BRANCH_PREFIX,
    DELEGATED_WORKTREE_META_KEY, WORKTREE_ISOLATION_META_KEY,
};

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use chrono::Utc;
use dashmap::DashMap;
use otto_core::agent_runtime::{
    ApprovalDecision, Attachment, CancelReason, ContextHandoff, CreateRuntimeSessionReq,
    PromptDelivery, ProviderFailure, ProviderSession, ProviderSessionStatus, ProviderThread,
    ProviderTurn, ProviderTurnStatus, QueuedPrompt, ResponseCapability, RuntimeEvent,
    RuntimeEventBody, RuntimePromptReq, RuntimePromptResp, RuntimeReplay, RuntimeRequest,
    RuntimeRequestStatus, RuntimeSession, RuntimeSessionStatus, TurnItem, TurnItemKind,
    TurnItemStatus, TurnOrigin, TurnTerminalStatus,
};
use otto_core::{new_id, Error, Id, Result};
use otto_state::{AgentRuntimeRepo, NewRuntimeSession};
use tokio::sync::{mpsc, oneshot};

use crate::driver::{
    item, DriverEvent, DriverFactory, DriverStep, LaunchContext, StructuredDriver,
};
use crate::host::RuntimeHost;
use crate::process::{
    map_spawn_error, spawn_confirmable_child, ChildCommand, ChildControl, ChildMsg, ProcessStdin,
};
use crate::ring::{EventRing, RingLimits};

/// T3 Code `THREAD_RESUME_MAX_REPLAY_EVENTS` / `…_ENCODED_BYTES`.
pub const MAX_REPLAY_EVENTS: usize = 128;
pub const MAX_REPLAY_BYTES: usize = 1_048_576;
/// Default open linked threads one group may hold besides its root (`open_peer`).
/// Overridable live via `settings.thread_max_linked_open` (1..=100).
pub const MAX_LINKED_OPEN: usize = otto_core::agent_runtime::DEFAULT_MAX_LINKED_OPEN;

#[derive(Debug, Clone)]
pub struct RuntimeConfig {
    pub ring: RingLimits,
    /// Sequences reserved ahead in the DB (the floor a restart resumes above).
    pub seq_reserve: u64,
    /// After an interrupt, how long the provider gets to end the turn itself
    /// before its process group is killed.
    pub interrupt_grace: Duration,
    /// After `close` (stdin EOF), how long before SIGTERM / SIGKILL.
    pub close_grace: Duration,
    /// Streaming upserts of one item are coalesced to at most one per window
    /// (T3 Code: `CODEX_ASSISTANT_DELTA_FLUSH_INTERVAL_MS` = 50 in
    /// `CodexAdapterV2.ts:212`, `ThreadLiveEventCoalescer.ts:18`). The first
    /// chunk goes out at once; the latest text of a held item is flushed
    /// when the window ends or before any other event. Zero disables.
    pub stream_coalesce: Duration,
    /// Quiet period after which an idle agent-initiated turn (`origin: agent`)
    /// whose driver lacks a protocol turn-end frame (ACP `session/update`)
    /// settles cleanly to `Completed` and persists its items. Zero disables.
    pub autonomous_settle: Duration,
    /// Prompt attachments, one folder per session (`<dir>/<session>/<id>`).
    pub attachments_dir: PathBuf,
    /// How long a reopen waits for the resumed agent to get ready before
    /// trusting the resume (an exit before then = refused → fresh thread).
    pub start_wait: Duration,
    /// A turn that emits nothing for this long is stopped as stalled —
    /// unless it waits on a person (a pending approval) or on background
    /// work. Zero disables.
    pub stall_after: Duration,
    /// The same allowance while one of the turn's tools is still running
    /// (a long build, a subagent).
    pub stall_tool_after: Duration,
    /// Socket directory for detached `runtime-holder` processes (`<data_dir>/runtime-holders`).
    /// When `Some` and a [`crate::holder::HolderLauncher`] is configured or auto-detected,
    /// spawned CLIs survive `ottod` restarts.
    pub holders_dir: Option<PathBuf>,
    /// Explicit launcher binary for `runtime-holder` (tests pass `otto-runtime-holder`;
    /// `None` auto-detects `ottod runtime-holder` or `OTTO_RUNTIME_HOLDER_BIN`).
    pub holder_launcher: Option<crate::holder::HolderLauncher>,
    /// A spawned CLI that has not answered its handshake after this long
    /// is stopped with a clear error ([`HANDSHAKE_TIMEOUT`]). Zero disables.
    pub handshake_timeout: Duration,
    /// Where children start; `None` = the OS (holders when configured).
    pub transport: Option<Arc<dyn crate::process::ChildTransport>>,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            ring: RingLimits::default(),
            seq_reserve: 65_536,
            interrupt_grace: Duration::from_secs(10),
            close_grace: Duration::from_secs(3),
            stream_coalesce: Duration::from_millis(50),
            autonomous_settle: Duration::from_millis(1500),
            attachments_dir: std::env::temp_dir().join("otto-runtime-attachments"),
            start_wait: Duration::from_secs(20),
            stall_after: Duration::from_secs(15 * 60),
            stall_tool_after: Duration::from_secs(45 * 60),
            holders_dir: None,
            holder_launcher: None,
            handshake_timeout: HANDSHAKE_TIMEOUT,
            transport: None,
        }
    }
}

const K_SESSION: &str = "provider_session";
const K_THREAD: &str = "provider_thread";
const K_TURN: &str = "turn";
const K_ITEM: &str = "turn_item";
const K_REQUEST: &str = "runtime_request";
const K_PLAN: &str = "plan";
const K_QUEUE: &str = "queue";
const K_SUBMISSIONS: &str = "submission_receipts";
const K_INFLIGHT_QUEUE: &str = "inflight_queue";
const K_COMMANDS: &str = "commands";
const K_MCP: &str = "mcp_servers";

const MAX_SUBMISSION_RECEIPTS: usize = 1024;

/// Deterministic 128-bit fingerprint binding a client `submission_id` to the
/// complete prompt payload (text, every image/file attachment, provider,
/// account, model, effort, access mode, fresh_context, delivery, plan) so a
/// retry with edited content or added attachments is never silently swallowed
/// under an earlier receipt (OT-03.01).
pub(super) fn prompt_payload_fingerprint(req: &RuntimePromptReq) -> String {
    fn fnv_update(mut h: u64, bytes: &[u8]) -> u64 {
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01B3);
        }
        h
    }
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x8422_2325_cbf2_9ce4;
    let mut feed = |tag: &[u8], data: &[u8]| {
        h1 = fnv_update(h1, tag);
        h1 = fnv_update(h1, &(data.len() as u64).to_le_bytes());
        h1 = fnv_update(h1, data);
        h2 = fnv_update(h2, data);
        h2 = fnv_update(h2, tag);
        h2 = fnv_update(h2, &(data.len() as u64).to_be_bytes());
    };
    feed(b"text", req.text.as_bytes());
    feed(
        b"provider",
        req.provider.as_deref().unwrap_or("").as_bytes(),
    );
    feed(
        b"account",
        req.account_id.as_deref().unwrap_or("").as_bytes(),
    );
    feed(b"model", req.model.as_deref().unwrap_or("").as_bytes());
    feed(b"effort", req.effort.as_deref().unwrap_or("").as_bytes());
    feed(
        b"access",
        req.access_mode.map(|a| a.as_str()).unwrap_or("").as_bytes(),
    );
    feed(b"fresh", &[u8::from(req.fresh_context)]);
    feed(b"plan", &[u8::from(req.plan)]);
    feed(b"delivery", format!("{:?}", req.delivery).as_bytes());
    for img in &req.images {
        feed(b"img_mime", img.mime.as_bytes());
        feed(b"img_name", img.name.as_deref().unwrap_or("").as_bytes());
        feed(b"img_data", img.data_base64.as_bytes());
    }
    for file in &req.files {
        feed(b"file_mime", file.mime.as_bytes());
        feed(b"file_name", file.name.as_bytes());
        feed(b"file_data", file.data_base64.as_bytes());
    }
    format!("{h1:016x}{h2:016x}")
}

/// Persisted submission receipt entry for restart-safe idempotency (OT-03.01).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct StoredSubmissionReceipt {
    pub(super) resp: RuntimePromptResp,
    pub(super) payload_fingerprint: String,
    pub(super) recorded_at_ms: i64,
}

/// Durable per-session submission ledger stored in `runtime_entities` under
/// [`K_SUBMISSIONS`] so accepted direct submissions survive daemon restart
/// and eviction uncertainty is reported explicitly (OT-03.01).
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub(super) struct PersistedSubmissionLedger {
    #[serde(default)]
    pub(super) receipts: HashMap<String, StoredSubmissionReceipt>,
    #[serde(default)]
    pub(super) order: VecDeque<String>,
    #[serde(default)]
    pub(super) evicted_count: u64,
}

/// Authoritative status for a client-generated `submission_id` (OT-03.01).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct PromptSubmissionStatus {
    pub submission_id: String,
    /// `"pending"`, `"delivered"`, `"queued"`, `"expired"`, or `"not_found"`.
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queued_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sequence: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payload_fingerprint: Option<String>,
}

/// A queued message as persisted: the whole prompt (its images / files
/// too), so it goes out unchanged after a restart.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct QueuedRecord {
    id: Id,
    created_at: chrono::DateTime<Utc>,
    #[serde(with = "admission::shared_req")]
    req: Arc<RuntimePromptReq>,
    /// A child thread's answer waiting for this (parent) thread's agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    wake: Option<children::WakeKey>,
    /// Its last delivery failed: kept (never lost), skipped by the drain
    /// until a person retries, edits or removes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    /// Prerequisite queued-message IDs that must complete cleanly before this
    /// record may drain (OT-03.04). Persisted across disconnects and restarts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    depends_on: Vec<Id>,
    /// Client-assigned stable submission ID for idempotent retries and
    /// authoritative delivery reconciliation (OT-03.01).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    submission_id: Option<String>,
}

impl QueuedRecord {
    fn public(&self) -> QueuedPrompt {
        QueuedPrompt {
            id: self.id.clone(),
            text: self.req.text.clone(),
            attachments: (self.req.images.len() + self.req.files.len()).min(u32::MAX as usize)
                as u32,
            created_at: self.created_at,
            error: self.error.clone(),
        }
    }
}

pub(crate) use projection::Projection;

pub(super) enum ProcTransport {
    Direct {
        stdin: ProcessStdin,
        control: mpsc::UnboundedSender<ChildControl>,
    },
    Held {
        client: crate::holder::HolderClient,
        acked_seq: u64,
        claude_login: Option<Option<PathBuf>>,
        last_checkpoint_at: Option<Instant>,
        checkpoint_dirty: bool,
        #[cfg(test)]
        checkpoint_writes: usize,
    },
}

pub(super) struct Proc {
    pub(super) epoch: u64,
    /// Separate from visible turn status. A first prompt can already be
    /// "running" while the driver still waits for its startup reply.
    pub(super) handshake_pending: bool,
    /// A replacement process for a conversation confirmed missing. Commit
    /// the boundary and new native key together when this handshake succeeds.
    pub(super) recovering: bool,
    pub(super) request_ids: RequestIds,
    pub(super) pid: u32,
    pub(super) transport: ProcTransport,
    pub(super) driver: Box<dyn StructuredDriver>,
}

impl Proc {
    fn send_stdin(&self, line: String) -> bool {
        match &self.transport {
            ProcTransport::Direct { stdin, .. } => stdin.send(line),
            ProcTransport::Held { client, .. } => client.send_stdin(line),
        }
    }

    fn interrupt_process_group(&self) {
        match &self.transport {
            ProcTransport::Direct { control, .. } => {
                let _ = control.send(ChildControl::Signal(libc::SIGINT));
            }
            ProcTransport::Held { client, .. } => {
                client.signal(crate::holder::HolderSignal::Interrupt);
            }
        }
    }

    fn kill_process_group(&self) {
        match &self.transport {
            ProcTransport::Direct { control, .. } => {
                let _ = control.send(ChildControl::Signal(libc::SIGKILL));
            }
            ProcTransport::Held { client, .. } => {
                client.signal(crate::holder::HolderSignal::Kill);
            }
        }
    }
}

pub(super) struct ActiveTurn {
    pub(super) id: Id,
    pub(super) origin: TurnOrigin,
    /// In-flight ACP terminal/wait_for_exit calls can have no timeline row.
    client_terminal_waits: usize,
    pub(super) interrupting: bool,
    /// Inactivity allowance that triggered the stop, before the provider
    /// closes its tools or acknowledges the interrupt.
    pub(super) stalled_after: Option<Duration>,
    /// Monotonic start timestamp for measuring time-to-first-useful-response (OT-04.23).
    pub(super) started_at: Instant,
    /// Whether this turn has already recorded its first useful output sample (OT-04.23).
    pub(super) first_useful_recorded: bool,
}

/// Deferred commit record for [`TurnContextHook`] held on [`State`] until
/// stdin writes for the turn (or its deferred `dispatch_turn`) succeed
/// (OT-07.02, OT-07.15).
pub(super) struct PendingTurnContextCommit {
    pub(super) turn_id: Id,
    pub(super) hook: Arc<dyn TurnContextHook>,
    pub(super) session_id: Id,
    pub(super) workspace_id: Id,
    pub(super) turn_number: u64,
    pub(super) delivery_token: Option<String>,
    pub(super) omission_token: Option<String>,
    pub(super) awaiting_dispatch: bool,
}

pub(super) struct State {
    pub(super) session: RuntimeSession,
    pub(super) next_seq: u64,
    pub(super) reserved: u64,
    pub(super) epoch: u64,
    /// Native identity is committed only after the first fresh prompt is accepted.
    pub(super) fresh_starting: bool,
    /// Prompt admission may have to launch a process with new settings
    /// before the driver can validate its input. Defer durable changes.
    staging_selection: bool,
    /// A provider switch in flight: what its first prompt hands over (`fresh.rs`).
    pub(super) handoff: Option<ContextHandoff>,
    /// Most recent interrupted provider switch conflict diagnostic (`switch_controls.rs`).
    pub(super) last_switch_conflict: Option<switch_controls::ProviderSwitchConflict>,
    pub(super) pending_context_commit: Option<PendingTurnContextCommit>,
    ring: EventRing,
    pub(super) proj: Projection,
    pub(super) turn: Option<ActiveTurn>,
    personal_chat_work: Option<otto_core::cancel_signal::InFlightGuard>,
    pub(super) proc: Option<Proc>,
    /// Streaming upserts waiting out their coalescing window (latest per id).
    pub(super) held: Vec<TurnItem>,
    /// Item IDs whose streaming text deltas were appended directly into
    /// `proj.items` during their coalescing window (zero full-string clones
    /// until flush; Codex #51).
    held_delta_ids: Vec<Id>,
    /// Coalesced command output chunks `(item_id, chunk, first_held_at)` waiting
    /// out their stream-coalescing window.
    held_cmd_output: Vec<(Id, String, Instant)>,
    /// When each streaming item was last emitted.
    stream_emitted: HashMap<Id, Instant>,
    /// When each command item last emitted a `CommandOutputDelta`.
    cmd_stream_emitted: HashMap<Id, Instant>,
    /// Provider progress and the start of a new work interval after input.
    last_activity: Instant,
    /// Timeline activity, including daemon notices, for idle eviction.
    pub(super) last_runtime_activity: Instant,
    swarm_resume_key: Option<(u64, String)>,
    /// Prompts between admission and their turn's start (spawn, resume,
    /// attachments), and a Stop that landed meanwhile: it stops the turn
    /// once it runs (T3 Code #34912) instead of finding nothing to stop.
    starting: u32,
    stop_requested: bool,
    /// Values the person gave through a private secret request: masked in
    /// every event before it is projected, persisted or published.
    secrets: Vec<String>,
    /// `session.model` is what the agent reported, not a pin (a "Default
    /// model" thread): it is shown, never re-launched as `--model`.
    pub(super) model_from_provider: bool,
    /// Preserve whether the previous model was merely reported. A live
    /// refusal must not turn a CLI default into a durable model pin.
    pub(super) switch_from: Option<(Option<String>, bool)>,
    /// The idle release stopped its process: once that process is gone,
    /// nothing of the thread stays loaded (T3 Code #39049).
    released: bool,
    /// Background work ended with no turn running: the agent may start its
    /// own turn within `unattended::AUTO_TURN_GRACE`.
    background_ended_idle_at: Option<Instant>,
    /// Recent accepted submission receipts keyed by client `submission_id` for
    /// idempotent retries and authoritative delivery reconciliation (OT-03.01).
    pub(super) submission_receipts: HashMap<String, StoredSubmissionReceipt>,
    pub(super) submission_order: VecDeque<String>,
    pub(super) submission_evicted_count: u64,
    /// Durable association between a dequeued prerequisite record and its
    /// active turn so async dispatch refusal or timeout restores it to the
    /// queue before kicking dependents (OT-03.04).
    pub(in crate::runtime) active_queue_prereq: Option<(drain::QueuedTurn, QueuedRecord)>,
    /// Requested vs adapter-acknowledged reasoning effort records per turn (OT-04.11).
    pub(super) reasoning_acks: HashMap<Id, provider_negotiation::ReasoningAckRecord>,
    /// Pending live in-place model change awaiting wire acknowledgement (OT-04.26).
    pub(super) pending_model_switch: Option<provider_negotiation::PendingInPlaceChange>,
    pub(super) in_place_state: Option<provider_negotiation::InPlaceSessionState>,
}

impl State {
    /// Record an accepted submission receipt under `submission_id` and persist
    /// the bounded ledger so status/idempotency survive daemon restart (OT-03.01).
    pub(in crate::runtime) fn record_submission_receipt(
        &mut self,
        persist: &PersistSender,
        sid: String,
        payload_fingerprint: String,
        resp: RuntimePromptResp,
    ) {
        if !self.submission_receipts.contains_key(&sid) {
            self.submission_order.push_back(sid.clone());
            while self.submission_order.len() > MAX_SUBMISSION_RECEIPTS {
                if let Some(old) = self.submission_order.pop_front() {
                    self.submission_receipts.remove(&old);
                    self.submission_evicted_count = self.submission_evicted_count.saturating_add(1);
                }
            }
        }
        self.submission_receipts.insert(
            sid,
            StoredSubmissionReceipt {
                resp,
                payload_fingerprint,
                recorded_at_ms: Utc::now().timestamp_millis(),
            },
        );
        let ledger = PersistedSubmissionLedger {
            receipts: self.submission_receipts.clone(),
            order: self.submission_order.clone(),
            evicted_count: self.submission_evicted_count,
        };
        let _ = persist.send(PersistOp::Submissions(self.session.last_sequence, ledger));
    }
    /// When the oldest held streaming upsert is due.
    fn held_deadline(&self, window: Duration) -> Option<Instant> {
        self.held
            .iter()
            .map(|i| &i.id)
            .chain(self.held_delta_ids.iter())
            .filter_map(|id| self.stream_emitted.get(id))
            .copied()
            .chain(self.held_cmd_output.iter().map(|(_, _, at)| *at))
            .min()
            .map(|t| t + window)
    }
}

pub(super) struct Live {
    /// Serializes prompt admission, queue delivery and fresh provider replacement.
    prompt_lock: tokio::sync::Mutex<()>,
    steer_lock: Arc<tokio::sync::Mutex<()>>,
    spawn_lock: tokio::sync::Mutex<()>,
    /// One queue drain at a time (a queued message is sent exactly once).
    drain_lock: tokio::sync::Mutex<()>,
    state: Mutex<State>,
    /// External turn/request changes can arm a deadline while the child is silent.
    deadline_changed: tokio::sync::Notify,
    /// Wakes `descendants::watch` immediately when `st.proc` ends or detaches.
    pub(super) proc_ended: tokio::sync::Notify,
    persist: PersistSender,
    /// Set during `shutdown_for_restart` so `descendants::watch` does not kill
    /// Claude background processes when `st.proc` is detached.
    pub(super) detaching_for_restart: std::sync::atomic::AtomicBool,
    /// Sub-threads' wakes announced but not queued yet (`unattended`).
    pending_wakes: Mutex<Vec<String>>,
    /// Turns a sub-thread's reply started (`drain_queue`): not a person's.
    wake_turns: Mutex<std::collections::HashSet<Id>>,
    /// Who is answering a request (`RuntimeRequest::resolved_by`), by id.
    resolvers: Mutex<HashMap<Id, Id>>,
    /// A pre-admitted machine place for the next spawn (`TurnOpts::permit`,
    /// or the create's `meta.admission_permit`, stripped before the row).
    permit: Mutex<Option<String>>,
    /// Submissions currently in-flight (`submission_id -> payload_fingerprint`)
    /// recorded BEFORE acquiring `prompt_lock` so concurrent `submission_status`
    /// queries return `"pending"` instead of `"not_found"` (OT-03.01).
    in_flight_submissions: Mutex<HashMap<String, String>>,
}

impl Live {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Staged turn-context payload produced right before a real outbound turn
/// prompt is dispatched to a driver (OT-07.02, OT-07.15).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StagedTurnContext {
    pub prompt_prefix: Option<String>,
    pub omitted_sections: Vec<String>,
    pub delivery_token: Option<String>,
    pub omission_token: Option<String>,
}

/// Zero-dependency host hook invoked by [`AgentRuntime`] around real outbound
/// turn dispatches so decision deltas (OT-07.02) and one-turn omissions
/// (OT-07.15) stage before send and commit ONLY after driver send succeeds.
pub trait TurnContextHook: Send + Sync + 'static {
    fn stage_turn(
        &self,
        session_id: &str,
        workspace: &otto_core::domain::Workspace,
        viewer_id: Option<&str>,
        cwd: &str,
        provider: &str,
        turn_number: u64,
    ) -> StagedTurnContext;

    fn commit_turn(
        &self,
        session_id: &str,
        workspace_id: &str,
        turn_number: u64,
        delivery_token: Option<&str>,
        omission_token: Option<&str>,
    );
}

pub(super) struct Inner {
    /// This runtime, for work a sync path hands off (draining the queue).
    me: Weak<Inner>,
    repo: AgentRuntimeRepo,
    mcp_approvals: std::sync::OnceLock<otto_state::McpApprovalRepo>,
    host: Arc<dyn RuntimeHost>,
    drivers: Arc<dyn DriverFactory>,
    config: RuntimeConfig,
    live: DashMap<Id, Arc<Live>>,
    loading: otto_core::keyed_lock::KeyedLocks<Id>,
    /// Where settled turns' token usage goes (`usage_hook`); unset = nowhere.
    usage: std::sync::OnceLock<Arc<otto_usage::UsageEngine>>,
    spend_check: std::sync::OnceLock<Arc<otto_sessions::manager::SpendCheck>>,
    /// Host-installed isolated worktree provisioner (`worktree_writers`).
    worktree_provisioner:
        std::sync::OnceLock<Arc<dyn worktree_writers::DelegatedWorktreeProvisioner>>,
    /// Agent-to-agent prompts per linked group since a person's last one.
    loop_guard: loop_guard::LoopGuard,
    /// The armed "Resume at reset" timer per session; its lock makes a
    /// timer's check-and-clear atomic against a re-arm or cancel.
    resume_timers: tokio::sync::Mutex<HashMap<Id, tokio::task::AbortHandle>>,
    /// Per-adapter control capability overrides for provider switch checks (`switch_controls.rs`).
    adapter_capabilities: DashMap<String, switch_controls::ProviderCapabilities>,
    /// Upgrade rehearsal & activation gate when installed (OT-04.03).
    activation_gate: Option<Arc<rehearsal::AdapterActivationGate>>,
    /// Durable account governance store (quotas, workspace pins, aliases,
    /// retirement/migration, login failures, adapter commands, settings diffs,
    /// latency samples, billing arrangements; OT-04.06..04.25).
    governance: Arc<account_governance::AccountGovernanceStore>,
    /// Optional host-supplied turn-context hook (OT-07.02, OT-07.15).
    turn_context_hook: std::sync::RwLock<Option<Arc<dyn TurnContextHook>>>,
}

/// Cheap to clone.
#[derive(Clone)]
pub struct AgentRuntime {
    inner: Arc<Inner>,
}

impl AgentRuntime {
    pub fn new(
        repo: AgentRuntimeRepo,
        host: Arc<dyn RuntimeHost>,
        drivers: Arc<dyn DriverFactory>,
        config: RuntimeConfig,
    ) -> Self {
        Self::new_with_parts(repo, host, drivers, config, None, None)
    }

    /// Construct a runtime whose driver creation is governed by `gate`
    /// (`daemon_runtime` uses this so all live spawns pass through
    /// [`rehearsal::AdapterActivationGate`], OT-04.03).
    pub fn with_activation_gate(
        repo: AgentRuntimeRepo,
        host: Arc<dyn RuntimeHost>,
        gate: Arc<rehearsal::AdapterActivationGate>,
        config: RuntimeConfig,
    ) -> Self {
        let drivers: Arc<dyn DriverFactory> = gate.clone();
        let gov_path = config
            .holders_dir
            .as_ref()
            .and_then(|d| d.parent())
            .map(|p| p.join("account-governance.json"));
        Self::new_with_parts(repo, host, drivers, config, Some(gate), gov_path)
    }

    fn new_with_parts(
        repo: AgentRuntimeRepo,
        host: Arc<dyn RuntimeHost>,
        drivers: Arc<dyn DriverFactory>,
        config: RuntimeConfig,
        activation_gate: Option<Arc<rehearsal::AdapterActivationGate>>,
        governance_path: Option<PathBuf>,
    ) -> Self {
        let governance = Arc::new(account_governance::AccountGovernanceStore::open(
            governance_path,
        ));
        Self {
            inner: Arc::new_cyclic(|me| Inner {
                me: me.clone(),
                repo,
                mcp_approvals: Default::default(),
                host,
                drivers,
                config,
                live: DashMap::new(),
                loading: otto_core::keyed_lock::KeyedLocks::new(),
                usage: std::sync::OnceLock::new(),
                spend_check: std::sync::OnceLock::new(),
                worktree_provisioner: std::sync::OnceLock::new(),
                loop_guard: Default::default(),
                resume_timers: Default::default(),
                adapter_capabilities: DashMap::new(),
                activation_gate,
                governance,
                turn_context_hook: std::sync::RwLock::new(None),
            }),
        }
    }

    pub fn set_spend_check(&self, check: Arc<otto_sessions::manager::SpendCheck>) {
        let _ = self.inner.spend_check.set(check);
    }

    /// Install or replace the runtime's [`TurnContextHook`] (OT-07.02, OT-07.15).
    pub fn set_turn_context_hook(&self, hook: Arc<dyn TurnContextHook>) {
        *self
            .inner
            .turn_context_hook
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(hook);
    }

    /// Builder-style variant of [`Self::set_turn_context_hook`] (OT-07.02, OT-07.15).
    pub fn with_turn_context_hook(self, hook: Arc<dyn TurnContextHook>) -> Self {
        self.set_turn_context_hook(hook);
        self
    }

    /// Read the installed [`TurnContextHook`], if any.
    pub(crate) fn turn_context_hook(&self) -> Option<Arc<dyn TurnContextHook>> {
        self.inner
            .turn_context_hook
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Access the runtime's [`rehearsal::AdapterActivationGate`] when installed (OT-04.03).
    pub fn activation_gate(&self) -> Option<&Arc<rehearsal::AdapterActivationGate>> {
        self.inner.activation_gate.as_ref()
    }

    /// Access the runtime's [`account_governance::AccountGovernanceStore`] (OT-04.06..04.25).
    pub fn governance(&self) -> &Arc<account_governance::AccountGovernanceStore> {
        &self.inner.governance
    }

    /// Rehearse (and optionally activate) a staged CLI candidate executable
    /// through the runtime's [`rehearsal::AdapterActivationGate`] (OT-04.03).
    pub fn rehearse_staged_cli(
        &self,
        provider: otto_core::agent_runtime::RuntimeProvider,
        candidate_version: impl Into<String>,
        executable_path: impl Into<String>,
        probe_live_binary: bool,
        activate: bool,
    ) -> Result<rehearsal::RehearsalReport> {
        let gate = self.inner.activation_gate.as_ref().ok_or_else(|| {
            Error::Invalid("adapter activation gate is not installed on this runtime".into())
        })?;
        Ok(gate.rehearse_staged_cli(
            provider,
            candidate_version,
            executable_path,
            probe_live_binary,
            activate,
        ))
    }

    /// Collect live queued prompts across loaded sessions for an account impact
    /// preview (OT-04.16).
    pub fn live_account_queued_jobs(
        &self,
        provider: &str,
        account_id: &str,
    ) -> Vec<AccountBoundJob> {
        let mut out = Vec::new();
        for entry in self.inner.live.iter() {
            let st = entry.value().lock();
            if st.session.provider_slug() != provider {
                continue;
            }
            if st.session.account_id() != Some(account_id) {
                continue;
            }
            for q in &st.proj.queue {
                out.push(AccountBoundJob {
                    job_id: format!("queue:{}:{}", st.session.id, q.id),
                    title: q.req.text.chars().take(80).collect(),
                    kind: JobKind::QueuedPrompt,
                    provider: provider.to_string(),
                    account_id: account_id.to_string(),
                    account_alias: None,
                    workspace_id: st.session.workspace_id.clone(),
                    next_run_at_ms: None,
                    migrated_from_account_id: None,
                });
            }
        }
        out
    }

    /// Preview affected queued prompts and scheduled jobs before renaming or
    /// retiring an account profile (OT-04.16).
    pub fn preview_account_profile_impact(
        &self,
        provider: &str,
        account_id: &str,
        action: ProfileChangeAction,
    ) -> ProfileChangeImpactReport {
        let live_queued = self.live_account_queued_jobs(provider, account_id);
        self.inner
            .governance
            .identify_impact(provider, account_id, &live_queued, action)
    }

    /// Preview account impact including live queued prompts AND persisted
    /// scheduled tasks owned by `owner` (OT-04.16).
    pub async fn preview_account_profile_impact_for_owner(
        &self,
        owner: &Id,
        provider: &str,
        account_id: &str,
        action: ProfileChangeAction,
    ) -> ProfileChangeImpactReport {
        let mut extra = self.live_account_queued_jobs(provider, account_id);
        extra.extend(self.inner.host.list_persisted_scheduled_jobs(owner).await);
        self.inner
            .governance
            .identify_impact(provider, account_id, &extra, action)
    }

    /// Configured named provider accounts for `owner` from host persistence
    /// (OT-04.16, OT-04.17, OT-04.21, OT-04.23).
    pub async fn host_provider_accounts(
        &self,
        owner: &Id,
    ) -> Vec<otto_core::provider_accounts::ProviderAccount> {
        self.inner.host.list_provider_accounts(owner).await
    }

    /// Seed real configured accounts and persisted scheduled tasks for `owner`
    /// into the governance store so rename/retirement operate on live records
    /// rather than test-only in-memory fixtures (OT-04.17, OT-04.21).
    pub async fn sync_owner_accounts_and_jobs(&self, owner: &Id) {
        let accounts = self.inner.host.list_provider_accounts(owner).await;
        let existing_ids: std::collections::HashSet<String> = self
            .inner
            .governance
            .snapshot()
            .profiles
            .into_iter()
            .map(|p| p.account_id)
            .collect();
        for acct in accounts {
            if !existing_ids.contains(&acct.id) {
                self.inner.governance.upsert_profile(AccountProfileEntry {
                    account_id: acct.id.clone(),
                    provider: acct.provider.clone(),
                    stable_alias: format!("{}-{}", acct.provider, acct.id),
                    display_name: acct.label,
                    available: self.inner.host.is_provider_enabled(&acct.provider),
                    status: AccountLifecycleStatus::Active,
                    retired_at_ms: None,
                    migrated_to_account_id: None,
                });
            }
        }
        for job in self.inner.host.list_persisted_scheduled_jobs(owner).await {
            self.inner.governance.register_job(job);
        }
    }

    /// Rename a named account against BOTH the host's persisted account record
    /// and the governance alias store (OT-04.21).
    pub async fn rename_account_for_owner(
        &self,
        owner: &Id,
        account_id: &str,
        new_display_name: &str,
        now_ms: i64,
    ) -> Result<AliasRenameResult> {
        self.sync_owner_accounts_and_jobs(owner).await;
        // Persist against the real provider_accounts DB table first when backed.
        let _ = self
            .inner
            .host
            .rename_provider_account(owner, account_id, new_display_name)
            .await?;
        self.inner
            .governance
            .rename_display_name(account_id, new_display_name, now_ms)
            .map_err(Error::Invalid)
    }

    /// Migrate bound jobs and retire an account against BOTH persisted
    /// `scheduled_tasks` / `provider_accounts` records and the governance store
    /// (OT-04.17).
    pub async fn retire_account_for_owner(
        &self,
        owner: &Id,
        account_id: &str,
        target_account_id: Option<&str>,
        now_ms: i64,
    ) -> Result<AccountRetirementReceipt> {
        self.sync_owner_accounts_and_jobs(owner).await;
        let receipt = self
            .inner
            .governance
            .migrate_and_retire_opt(account_id, target_account_id, now_ms)
            .map_err(|e| Error::Conflict(format!("{e:?}")))?;
        self.inner
            .host
            .migrate_persisted_scheduled_jobs(account_id, target_account_id)
            .await?;
        let _ = self
            .inner
            .host
            .retire_provider_account(owner, account_id)
            .await?;
        Ok(receipt)
    }

    /// Compute non-secret profile override diff combining live workspace
    /// defaults + isolated native profile files with any explicit governance
    /// overrides (OT-04.20).
    pub async fn profile_override_diff_live(
        &self,
        workspace_id: &Id,
        provider: &str,
        account_id: &str,
    ) -> ProfileOverrideReport {
        let live_read = self
            .inner
            .host
            .read_profile_non_secret_settings(workspace_id, provider, account_id)
            .await;
        let snap = self.inner.governance.snapshot();
        let mut ws_defaults = std::collections::BTreeMap::new();
        let mut prof_settings = std::collections::BTreeMap::new();
        let mut home = format!("{provider}/{account_id}");
        let mut source_file = format!("{provider}/{account_id}/settings.json");

        if let Some((live_ws, live_prof, live_home, live_src)) = live_read {
            ws_defaults.extend(live_ws);
            prof_settings.extend(live_prof);
            home = live_home;
            source_file = live_src;
        }
        if let Some(explicit_ws) = snap.workspace_defaults.get(workspace_id) {
            for (k, v) in explicit_ws {
                ws_defaults.insert(k.clone(), v.clone());
            }
        }
        let pkey = account_governance::isolation_key(provider, Some(account_id));
        if let Some(explicit_prof) = snap.profile_settings.get(&pkey) {
            if !explicit_prof.profile_home.is_empty() {
                home = explicit_prof.profile_home.clone();
            }
            if !explicit_prof.source_file.is_empty() {
                source_file = explicit_prof.source_file.clone();
            }
            for (k, v) in &explicit_prof.values {
                prof_settings.insert(k.clone(), v.clone());
            }
        }

        let label = self.inner.governance.label_for(provider, Some(account_id));
        let profile = account_governance::ProfileNonSecretSettings {
            profile_home: home,
            source_file,
            values: prof_settings,
        };
        account_governance::diff_native_profile_overrides(
            workspace_id,
            provider,
            account_id,
            &label,
            &ws_defaults,
            &profile,
        )
    }

    /// Read requested vs adapter-acknowledged reasoning effort records for all
    /// turns of session `id` (OT-04.11).
    pub async fn reasoning_acknowledgements(
        &self,
        id: &Id,
    ) -> Result<Vec<provider_negotiation::ReasoningAckRecord>> {
        let live = self.live(id).await?;
        let st = live.lock();
        Ok(st.reasoning_acks.values().cloned().collect())
    }

    /// Inspect the live in-place model/effort staged state for session `id` (OT-04.26).
    pub async fn in_place_selection_state(
        &self,
        id: &Id,
    ) -> Result<provider_negotiation::InPlaceSessionState> {
        let live = self.live(id).await?;
        let st = live.lock();
        Ok(st
            .in_place_state
            .clone()
            .unwrap_or_else(|| provider_negotiation::InPlaceSessionState {
                session_id: st.session.id.clone(),
                provider: st.session.provider_slug().to_string(),
                account_id: st.session.account_id().map(str::to_string),
                native_thread_id: st.session.native_thread_id.clone(),
                provider_available: true,
                supports_live_model_switch: st
                    .proc
                    .as_ref()
                    .is_some_and(|p| p.driver.switches_model_live()),
                supports_live_effort_switch: true,
                supported_models: Vec::new(),
                supported_efforts: st.session.capabilities.efforts.clone(),
                active_model: st.session.model.clone(),
                active_effort: st.session.effort.clone(),
                process_generation: st.epoch as u32,
                pending_change: st.pending_model_switch.clone(),
            }))
    }

    /// Evaluate fallback billing arrangement transition for switching session
    /// `id` onto a fallback provider/account (OT-04.25).
    pub async fn evaluate_session_fallback_billing(
        &self,
        id: &Id,
        target_provider: &str,
        target_account_id: Option<&str>,
    ) -> Result<FallbackBillingFlag> {
        let live = self.live(id).await?;
        let (cur_provider, cur_slug, cur_account) = {
            let st = live.lock();
            (
                st.session.provider,
                st.session.provider_slug().to_string(),
                st.session.account_id().map(str::to_string),
            )
        };
        let target_available = self
            .resolve_target_provider(cur_provider, Some(target_provider))
            .ok()
            .is_some_and(|(p, _)| self.inner.drivers.create(p).is_some());
        let primary =
            self.inner
                .governance
                .billing_profile_for(&cur_slug, cur_account.as_deref(), true);
        let fallback = self.inner.governance.billing_profile_for(
            target_provider,
            target_account_id,
            target_available,
        );
        Ok(evaluate_fallback_billing(&primary, &fallback))
    }

    pub fn repo(&self) -> &AgentRuntimeRepo {
        &self.inner.repo
    }

    /// Keep `value` (a secret the person gave through a private request) out
    /// of this thread's timeline and database: from now on every event of
    /// the loaded session masks it (values under 4 characters are left
    /// alone, so short words are not mangled).
    pub async fn redact_value(&self, id: &Id, value: &str) -> Result<()> {
        let value = value.trim();
        if value.chars().count() >= 4 {
            let live = self.live(id).await?;
            let mut st = live.lock();
            if !st.secrets.iter().any(|s| s == value) {
                st.secrets.push(value.to_string());
            }
        }
        Ok(())
    }

    /// Whether any loaded session has a turn running or starting (the
    /// daemon's keep-awake hold reads this).
    pub fn any_turn_running(&self) -> bool {
        self.inner.live.iter().any(|e| {
            let st = e.value().lock();
            st.turn.is_some() || st.starting > 0
        })
    }

    // ---- sessions -------------------------------------------------------

    pub async fn create(
        &self,
        user: &Id,
        ws_id: &Id,
        req: CreateRuntimeSessionReq,
    ) -> Result<RuntimeSession> {
        self.create_linked(user, ws_id, req, None).await
    }

    async fn create_linked(
        &self,
        user: &Id,
        ws_id: &Id,
        req: CreateRuntimeSessionReq,
        parent_id: Option<Id>,
    ) -> Result<RuntimeSession> {
        let provider = req
            .provider
            .ok_or_else(|| Error::Invalid("provider is required".into()))?;
        let effective_slug = req
            .meta
            .as_ref()
            .and_then(|m| m.get(otto_core::agent_runtime::PROVIDER_SLUG_META_KEY))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| provider.as_str());
        if !self.inner.host.is_provider_enabled(effective_slug) {
            return Err(Error::Invalid(format!(
                "unknown or disabled runtime provider '{effective_slug}'"
            )));
        }
        if self.inner.drivers.create(provider).is_none() {
            return Err(Error::Invalid(format!(
                "no structured driver for provider '{}' yet",
                provider.as_str()
            )));
        }
        // OT-04.07: Enforce persisted workspace approved-account pins on create.
        let requested_account = req
            .meta
            .as_ref()
            .and_then(|m| m.get("account_id"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(decision) = self.inner.governance.check_workspace_account_admission(
            ws_id,
            effective_slug,
            requested_account,
            true,
        ) {
            if !decision.selectable {
                return Err(Error::Forbidden(decision.reason));
            }
        }
        let ws = self.inner.host.workspace(ws_id).await?;
        let cwd = req
            .cwd
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| ws.root_path.clone());
        if !std::path::Path::new(&cwd).is_absolute() {
            return Err(Error::Invalid("cwd must be an absolute path".into()));
        }
        let title = req
            .title
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| format!("{effective_slug} thread"));
        let model = req
            .model
            .map(|m| m.trim().to_string())
            .filter(|m| !m.is_empty());
        if let Some(m) = &model {
            crate::http::drafts::validate_model_name(m)?;
        }
        if let Some(check) = self.inner.spend_check.get() {
            check(&ws.id, effective_slug).await?;
        }
        // A pre-admitted place rides the create; its key never reaches the row.
        let mut meta = req.meta;
        let permit = meta
            .as_mut()
            .and_then(otto_sessions::admission::take_permit_key);
        let linked_limit = if parent_id.is_some() {
            Some(self.inner.host.max_linked_open().await)
        } else {
            None
        };
        let rec = self
            .inner
            .repo
            .create_with_linked_limit(
                NewRuntimeSession {
                    id: new_id(),
                    workspace_id: ws.id.clone(),
                    provider,
                    title,
                    cwd,
                    model,
                    access_mode: req
                        .access_mode
                        .unwrap_or_else(|| self.inner.host.default_access_mode()),
                    created_by: user.clone(),
                    parent_id,
                    meta: meta.filter(|m| m.as_object().is_some_and(|o| !o.is_empty())),
                },
                linked_limit,
            )
            .await?;
        let id = rec.session.id.clone();
        if req.title_auto {
            self.inner
                .repo
                .set_title(&id, &rec.session.title, true)
                .await?;
        }
        // Spawn now so a refused folder / missing CLI fails the create.
        let live = self.live(&id).await?;
        *live.permit.lock().unwrap_or_else(|e| e.into_inner()) = permit;
        if let Err(e) = self.ensure_process(&live).await {
            self.inner.live.remove(&id);
            let _ = self.inner.repo.delete(&id).await;
            let _ = tokio::fs::remove_dir_all(self.attachments(&id)).await;
            return Err(e);
        }
        let s = live.lock().session.clone();
        Ok(s)
    }

    pub async fn get(&self, id: &Id) -> Result<RuntimeSession> {
        if let Some(live) = self.inner.live.get(id).map(|l| Arc::clone(l.value())) {
            return Ok(live.lock().session.clone());
        }
        Ok(self.inner.repo.get(id).await?.session)
    }

    pub async fn list(&self, ws: &Id, owner: Option<&Id>) -> Result<Vec<RuntimeSession>> {
        let recs = self.inner.repo.list(ws, owner).await?;
        Ok(self.with_live(recs))
    }

    /// [`Self::list`] narrowed to `meta.source` / `meta.origin.id` (either
    /// may be `None`), closed threads included — how an embedded page finds
    /// the thread it opened for this PR or connection.
    pub async fn list_filtered(
        &self,
        ws: &Id,
        owner: Option<&Id>,
        source: Option<&str>,
        origin_id: Option<&str>,
    ) -> Result<Vec<RuntimeSession>> {
        let recs = self
            .inner
            .repo
            .list_filtered(ws, owner, source, origin_id)
            .await?;
        Ok(self.with_live(recs))
    }

    /// Every workspace's sessions (`owner` = one creator's), live state applied.
    pub async fn list_all(&self, owner: Option<&Id>) -> Result<Vec<RuntimeSession>> {
        let recs = self.inner.repo.list_all(owner).await?;
        Ok(self.with_live(recs))
    }

    /// Sessions across an explicit set of viewable workspaces (pushes
    /// membership filtering into SQL before `LIMIT 500`).
    pub async fn list_all_in_workspaces(
        &self,
        owner: Option<&Id>,
        workspace_ids: &[Id],
    ) -> Result<Vec<RuntimeSession>> {
        let recs = self
            .inner
            .repo
            .list_all_in_workspaces(owner, workspace_ids)
            .await?;
        Ok(self.with_live(recs))
    }

    pub(crate) async fn viewable_workspace_ids(
        &self,
        user_id: &Id,
    ) -> Option<std::collections::HashSet<Id>> {
        self.inner.host.viewable_workspace_ids(user_id).await
    }

    /// Stored rows with each live session's in-memory state in their place.
    fn with_live(&self, recs: Vec<otto_state::RuntimeSessionRecord>) -> Vec<RuntimeSession> {
        recs.into_iter()
            .map(|r| match self.inner.live.get(&r.session.id) {
                Some(l) => l.lock().session.clone(),
                None => r.session,
            })
            .collect()
    }

    /// Record the agent-UI-control grant (closed sessions too — a revoke must
    /// always land). Keeps a live session's cached row in step.
    pub async fn set_ui_control(
        &self,
        id: &Id,
        record: serde_json::Value,
    ) -> Result<RuntimeSession> {
        self.inner.repo.set_ui_control(id, &record).await?;
        if let Some(live) = self.inner.live.get(id).map(|l| Arc::clone(l.value())) {
            let mut st = live.lock();
            st.session.ui_control = Some(record);
            return Ok(st.session.clone());
        }
        Ok(self.inner.repo.get(id).await?.session)
    }

    /// Rename (closed sessions too — they stay listed as history).
    pub async fn rename(&self, id: &Id, title: &str) -> Result<RuntimeSession> {
        let title = title.trim();
        if title.is_empty() {
            return Err(Error::Invalid("title is empty".into()));
        }
        let live = self.live(id).await?;
        self.inner.repo.set_title(id, title, false).await?;
        let mut st = live.lock();
        st.session.title = title.to_string();
        st.session.title_auto = false;
        let (status, last_error) = current_status(&st);
        set_session_status(&self.inner, &live, &mut st, status, last_error);
        Ok(st.session.clone())
    }

    /// The session's live entry, loaded from the DB on first use in this
    /// daemon life (its sequence resumes above the persisted floor).
    async fn live(&self, id: &Id) -> Result<Arc<Live>> {
        if let Some(l) = self.inner.live.get(id) {
            return Ok(Arc::clone(l.value()));
        }
        let _guard = self.inner.loading.lock(id).await;
        if let Some(l) = self.inner.live.get(id) {
            return Ok(Arc::clone(l.value()));
        }
        otto_telemetry::context::measure_result("threads.hydrate_db", async {
            let rec = self.inner.repo.get(id).await?;
            let raw_rows = self.inner.repo.raw_entities(id).await?;
            let (mut proj, persisted_submissions, persisted_inflight) =
                tokio::task::spawn_blocking(move || {
                    let mut submissions = PersistedSubmissionLedger::default();
                    let mut inflight: Option<QueuedRecord> = None;
                    let mut filtered = Vec::with_capacity(raw_rows.len());
                    for row in raw_rows {
                        if row.kind == K_SUBMISSIONS {
                            if let Ok(parsed) =
                                serde_json::from_str::<PersistedSubmissionLedger>(&row.payload_json)
                            {
                                submissions = parsed;
                            }
                        } else if row.kind == K_INFLIGHT_QUEUE {
                            if let Ok(parsed) =
                                serde_json::from_str::<Option<QueuedRecord>>(&row.payload_json)
                            {
                                inflight = parsed;
                            }
                        } else {
                            filtered.push(row);
                        }
                    }
                    let proj = Projection::load_raw(filtered);
                    (proj, submissions, inflight)
                })
                .await
                .map_err(|e| Error::Internal(format!("projection load join error: {e}")))?;
            // OT-03.04: If an in-flight prerequisite queue record survived a
            // crash/restart without settling cleanly, restore it at the front of
            // `proj.queue` marked failed so dependents stay held until retried.
            if let Some(mut rec) = persisted_inflight {
                if !proj.queue.iter().any(|q| q.id == rec.id) {
                    rec.error.get_or_insert_with(|| {
                        "Otto restarted during delivery. Check the conversation before retrying."
                            .into()
                    });
                    proj.queue.insert(0, rec);
                }
            }
            let (tx, rx) = persist_channel();
            let next_seq = rec.seq_reserved.max(rec.session.last_sequence) + 1;
            let live = Arc::new(Live {
                prompt_lock: tokio::sync::Mutex::new(()),
                steer_lock: Arc::default(),
                spawn_lock: tokio::sync::Mutex::new(()),
                drain_lock: tokio::sync::Mutex::new(()),
                deadline_changed: tokio::sync::Notify::new(),
                proc_ended: tokio::sync::Notify::new(),
                state: Mutex::new(State {
                    session: rec.session,
                    next_seq,
                    reserved: rec.seq_reserved,
                    epoch: 0,
                    fresh_starting: false,
                    staging_selection: false,
                    handoff: None,
                    last_switch_conflict: None,
                    pending_context_commit: None,
                    ring: EventRing::new(self.inner.config.ring),
                    proj,
                    turn: None,
                    personal_chat_work: None,
                    proc: None,
                    held: Vec::new(),
                    held_delta_ids: Vec::new(),
                    held_cmd_output: Vec::new(),
                    stream_emitted: HashMap::new(),
                    cmd_stream_emitted: HashMap::new(),
                    last_activity: Instant::now(),
                    last_runtime_activity: Instant::now(),
                    swarm_resume_key: None,
                    starting: 0,
                    stop_requested: false,
                    secrets: Vec::new(),
                    model_from_provider: false,
                    switch_from: None,
                    released: false,
                    background_ended_idle_at: None,
                    submission_receipts: persisted_submissions.receipts,
                    submission_order: persisted_submissions.order,
                    submission_evicted_count: persisted_submissions.evicted_count,
                    active_queue_prereq: None,
                    reasoning_acks: HashMap::new(),
                    pending_model_switch: None,
                    in_place_state: None,
                }),
                persist: tx,
                detaching_for_restart: std::sync::atomic::AtomicBool::new(false),
                pending_wakes: Mutex::new(Vec::new()),
                wake_turns: Mutex::default(),
                resolvers: Mutex::default(),
                permit: Mutex::default(),
                in_flight_submissions: Mutex::default(),
            });
            let entry = self.inner.live.entry(id.clone()).or_insert_with(|| {
                tokio::spawn(persister(self.inner.repo.clone(), id.clone(), rx));
                Arc::clone(&live)
            });
            let out = Arc::clone(entry.value());
            drop(entry);
            Ok(out)
        })
        .await
    }

    async fn ensure_process(&self, live: &Arc<Live>) -> Result<()> {
        self.ensure_process_for(live, false).await
    }

    async fn ensure_process_for(&self, live: &Arc<Live>, recover: bool) -> Result<()> {
        let _spawning = live.spawn_lock.lock().await;
        let session = {
            let st = live.lock();
            if st.session.status == RuntimeSessionStatus::Closed {
                return Err(Error::Conflict("the session is closed".into()));
            }
            if st.proc.is_some() {
                return Ok(());
            }
            let mut session = st.session.clone();
            if recover {
                // The durable key remains intact until this process is ready.
                session.native_thread_id = None;
            }
            if st.model_from_provider {
                session.model = None;
            }
            session
        };
        otto_telemetry::context::measure_result(
            "threads.spawn_driver",
            otto_core::heap(|| self.spawn_driver_inner(live, session)),
        )
        .await?;
        admission::watch_handshake(&self.inner, live);
        Ok(())
    }

    async fn spawn_driver_inner(&self, live: &Arc<Live>, session: RuntimeSession) -> Result<()> {
        // The machine place: a pre-admitted one claimed, else reserved at once
        // for a gated source — never a wait. Held until the child registered.
        let key = live.permit.lock().unwrap_or_else(|e| e.into_inner()).take();
        let _place = self.inner.host.admit_spawn(&session, key);
        let mut driver = self.inner.drivers.create(session.provider).ok_or_else(|| {
            Error::Invalid(format!(
                "no structured driver for provider '{}'",
                session.provider.as_str()
            ))
        })?;
        let ws = self.inner.host.workspace(&session.workspace_id).await?;
        let mut ctx = LaunchContext {
            session_id: session.id.clone(),
            cwd: session.cwd.clone(),
            model: session.model.clone(),
            resume: session.native_thread_id.clone(),
            sandboxed: self.inner.host.sandboxed(&session).await,
            access_mode: session.access_mode,
            mcp_servers: Vec::new(),
        };
        let mut spec = driver.launch(&ctx);
        let builtin_target = self
            .inner
            .host
            .builtin_context_target(session.provider_slug());
        ctx.mcp_servers = self
            .inner
            .host
            .prepare_spawn(&ws, &session, &mut spec, driver.mcp_delivery())
            .await?;
        if builtin_target
            && self
                .inner
                .host
                .builtin_context_target(session.provider_slug())
        {
            driver.mark_builtin_context_target();
        }
        // Off the runtime: a driver may read files the spec names.
        let (mut driver, mut spec) = tokio::task::spawn_blocking(move || {
            driver.adopt_spec(&mut spec);
            (driver, spec)
        })
        .await
        .map_err(|e| Error::Internal(format!("spawn preparation failed: {e}")))?;
        crate::acp_sideband::io::seed_resume(&mut *driver, ctx.resume.as_deref(), &session.cwd)
            .await;
        swarm_resume::seed_cards(live, &ctx, &mut *driver)?;
        // A host that left the tail in place (tests) still gets it last.
        let mut args = spec.args;
        args.append(&mut spec.tail_args);
        // Which Claude login this child runs as (its plan limits are recorded
        // per login); `None` = not Claude, `Some(None)` = the default login.
        let claude_login = (session.provider == otto_core::agent_runtime::RuntimeProvider::Claude)
            .then(|| {
                spec.env
                    .iter()
                    .find(|(k, _)| k == "CLAUDE_CONFIG_DIR")
                    .map(|(_, v)| PathBuf::from(v))
                    .or_else(|| {
                        self.inner
                            .host
                            .claude_config_dir_for(session.provider_slug())
                    })
            });
        let cmd = ChildCommand {
            program: spec.program.clone(),
            args,
            cwd: session.cwd.clone(),
            env: spec.env,
        };
        let transport = self.inner.config.transport.as_ref();
        if let (None, Some(holders_dir)) = (transport, self.inner.config.holders_dir.as_deref()) {
            if !self.inner.host.network_profile_active(&session)
                && self.inner.host.session_persistence_enabled().await
            {
                let launcher = self
                    .inner
                    .config
                    .holder_launcher
                    .clone()
                    .or_else(crate::holder::HolderLauncher::auto_detect);
                // A socket dir that can't be made private (another account
                // took the shared /tmp fallback) costs only restart survival.
                let socket = launcher.as_ref().and_then(|_| {
                    crate::holder::socket_path_for(holders_dir, &session.id)
                        .inspect_err(|e| {
                            tracing::warn!(session = %session.id, "runtime holder socket unavailable, spawning directly: {e}")
                        })
                        .ok()
                });
                if let (Some(launcher), Some(socket)) = (launcher, socket) {
                    return held_proc::spawn_via_holder(
                        &self.inner,
                        live,
                        &session,
                        driver,
                        &ctx,
                        cmd,
                        claude_login,
                        socket,
                        &launcher,
                    )
                    .await;
                }
            }
        }
        let child = transport
            .map_or_else(
                || spawn_confirmable_child(&cmd).map(|child| child.map_stdin(ProcessStdin::Pipe)),
                |t| {
                    t.spawn(&cmd)
                        .map(|child| child.map_stdin(ProcessStdin::Virtual))
                },
            )
            .map_err(|e| map_spawn_error(session.provider.as_str(), &spec.program, e))?;
        let cli_pid = child.pid;
        let (epoch, flushed) = {
            let mut st = live.lock();
            live.detaching_for_restart
                .store(false, std::sync::atomic::Ordering::Release);
            st.epoch += 1;
            let epoch = st.epoch;
            let spawn_mcp = self.inner.host.mcp_status(&session);
            let step = provider_lists::with_spawn_mcp(driver.start(&ctx), spawn_mcp);
            st.proc = Some(Proc {
                epoch,
                handshake_pending: true,
                recovering: ctx.resume.is_none() && st.session.native_thread_id.is_some(),
                request_ids: RequestIds::new(),
                pid: child.pid,
                transport: ProcTransport::Direct {
                    stdin: child.stdin,
                    control: child.control,
                },
                driver,
            });
            st.reserved = st.next_seq + self.inner.config.seq_reserve;
            let _ = live.persist.send(PersistOp::Reserve(st.reserved));
            let (ftx, frx) = oneshot::channel();
            let _ = live.persist.send(PersistOp::Flush(ftx));
            set_session_status(
                &self.inner,
                live,
                &mut st,
                ProviderSessionStatus::Starting,
                None,
            );
            apply_step_opts(&self.inner, live, &mut st, step, true, true);
            (epoch, frx)
        };
        if claude_login.is_some() && cli_pid != 0 {
            // Claude Code moves some jobs out of its group (see the module).
            descendants::watch(
                Arc::clone(&self.inner),
                Arc::clone(live),
                session.id.clone(),
                epoch,
                cli_pid,
            );
        }
        let pumped = pump(
            Arc::clone(&self.inner),
            Arc::clone(live),
            session.id.clone(),
            epoch,
            child.messages,
            claude_login,
        );
        unattended::register_and_pump(&self.inner, &session, cli_pid, pumped).await;
        // This life's sequence floor is durable before we return.
        let _ = flushed.await;
        Ok(())
    }

    // ---- turn control ---------------------------------------------------

    /// Image `n` a tool of item `item_id` left on disk (Codex `imageView` /
    /// `imageGeneration`): its mime type and bytes. Only a PNG, JPEG, GIF or
    /// WebP file (by its bytes) of at most 25 MB is served — the path comes
    /// from the agent, so nothing else on disk is.
    pub async fn tool_image(&self, id: &Id, item_id: &str, n: usize) -> Result<(String, Vec<u8>)> {
        let live = self.live(id).await?;
        let path = live
            .lock()
            .proj
            .items
            .get(item_id)
            .and_then(|i| match &i.kind {
                TurnItemKind::DynamicTool { image_files, .. } => image_files.get(n).cloned(),
                _ => None,
            })
            .ok_or_else(|| Error::NotFound("no such image".into()))?;
        let gone = || Error::NotFound("the image is gone".into());
        let row = self.get(id).await?;
        let ws_root = self
            .inner
            .host
            .workspace(&row.workspace_id)
            .await
            .ok()
            .map(|w| w.root_path);
        let path = crate::tool_images::confine_session_image(
            &path,
            &row.cwd,
            ws_root.as_deref(),
            &self.attachments(id),
        )
        .ok_or_else(gone)?;
        let meta = tokio::fs::metadata(&path).await.map_err(|_| gone())?;
        if !meta.is_file() || meta.len() > 25 * 1024 * 1024 {
            return Err(gone());
        }
        let bytes = tokio::fs::read(&path).await.map_err(|_| gone())?;
        let mime = crate::tool_images::image_mime(&bytes).ok_or_else(gone)?;
        Ok((mime.to_string(), bytes))
    }

    /// Interrupt the running turn. `false` when no turn was running.
    pub async fn interrupt(&self, id: &Id) -> Result<bool> {
        self.cancel_resume(id).await; // Stop (a family Stop too) cancels "Resume at reset"
        let live = self.live(id).await?;
        Ok(interrupt_turn(&self.inner, &live))
    }

    /// Answer a pending request (T3 Code `runtime-request.respond`).
    pub async fn respond(
        &self,
        id: &Id,
        request_id: &str,
        decision: ApprovalDecision,
    ) -> Result<()> {
        let live = self.live(id).await?;
        let mut st = live.lock();
        let pending = st
            .proj
            .requests
            .get(request_id)
            .is_some_and(|r| r.status == RuntimeRequestStatus::Pending);
        if !pending {
            return Err(Error::NotFound("no such pending request".into()));
        }
        let offered = st
            .proj
            .request_items
            .get(request_id)
            .and_then(|iid| st.proj.items.get(iid))
            .is_some_and(|item| match &item.kind {
                TurnItemKind::ApprovalRequest { options, .. } => {
                    decision == ApprovalDecision::Cancel
                        || options.iter().any(|o| o.decision == decision)
                }
                _ => false,
            });
        if !offered {
            return Err(Error::Invalid("that decision was not offered".into()));
        }
        let Some(proc) = st.proc.as_mut() else {
            return Err(Error::Conflict("the agent process exited".into()));
        };
        let native_id = proc.request_ids.native(request_id)?.to_string();
        let step = proc
            .driver
            .respond(&native_id, decision)
            .map_err(|e| Error::Conflict(e.0))?;
        resolve_request(
            &self.inner,
            &live,
            &mut st,
            request_id,
            RuntimeRequestStatus::Resolved,
            Some(decision),
            None,
        );
        if !has_pending(&st) {
            let next = settled_status(&st);
            set_session_status(&self.inner, &live, &mut st, next, None);
        }
        apply_step_opts(&self.inner, &live, &mut st, step, true, true);
        Ok(())
    }

    /// Answer only a live structured question. Validation precedes consuming the native request.
    pub async fn respond_question(
        &self,
        id: &Id,
        request_id: &str,
        answers: Vec<otto_core::agent_runtime::QuestionAnswer>,
    ) -> Result<()> {
        let live = self.live(id).await?;
        let mut st = live.lock();
        let request = st
            .proj
            .requests
            .get(request_id)
            .filter(|r| r.status == RuntimeRequestStatus::Pending)
            .ok_or_else(|| Error::NotFound("no such pending request".into()))?;
        if request.kind != otto_core::agent_runtime::RequestKind::Question {
            return Err(Error::Invalid(
                "this request needs an approval decision".into(),
            ));
        }
        otto_core::agent_runtime::validate_question_answers(&request.questions, &answers)
            .map_err(Error::Invalid)?;
        let Some(proc) = st.proc.as_mut() else {
            return Err(Error::Conflict("the agent process exited".into()));
        };
        let native_id = proc.request_ids.native(request_id)?.to_string();
        let step = proc
            .driver
            .respond_question(&native_id, &answers)
            .map_err(|e| Error::Conflict(e.0))?;
        if let Some(request) = st.proj.requests.get_mut(request_id) {
            request.answers = Some(answers);
        }
        resolve_request(
            &self.inner,
            &live,
            &mut st,
            request_id,
            RuntimeRequestStatus::Resolved,
            None,
            None,
        );
        if !has_pending(&st) {
            let next = settled_status(&st);
            set_session_status(&self.inner, &live, &mut st, next, None);
        }
        apply_step_opts(&self.inner, &live, &mut st, step, true, true);
        Ok(())
    }

    pub async fn dismiss_question(
        &self,
        id: &Id,
        request_id: &str,
        action: otto_core::agent_runtime::QuestionDismissAction,
    ) -> Result<()> {
        let live = self.live(id).await?;
        let mut st = live.lock();
        let request = st
            .proj
            .requests
            .get(request_id)
            .filter(|r| r.status == RuntimeRequestStatus::Pending)
            .ok_or_else(|| Error::NotFound("no such pending request".into()))?;
        if request.kind != otto_core::agent_runtime::RequestKind::Question {
            return Err(Error::Invalid(
                "this request needs an approval decision".into(),
            ));
        }
        let Some(proc) = st.proc.as_mut() else {
            return Err(Error::Conflict("the agent process exited".into()));
        };
        let native_id = proc.request_ids.native(request_id)?.to_string();
        let step = proc
            .driver
            .dismiss_question(&native_id, action)
            .map_err(|e| Error::Conflict(e.0))?;
        resolve_request(
            &self.inner,
            &live,
            &mut st,
            request_id,
            RuntimeRequestStatus::Cancelled,
            None,
            None,
        );
        if !has_pending(&st) {
            let next = settled_status(&st);
            set_session_status(&self.inner, &live, &mut st, next, None);
        }
        apply_step_opts(&self.inner, &live, &mut st, step, true, true);
        Ok(())
    }

    /// Close the session: end any turn as interrupted, stop the child, refuse
    /// further prompts. Idempotent.
    pub async fn close(&self, id: &Id) -> Result<RuntimeSession> {
        let s = {
            let live = self.live(id).await?;
            let _prompt = live.prompt_lock.lock().await;
            let mut timers = self.inner.resume_timers.lock().await;
            if let Some(timer) = timers.remove(id) {
                timer.abort();
            }
            let mut st = live.lock();
            close_locked(&self.inner, &live, &mut st)
        };
        evict_if_dead_after_flush(&self.inner, id).await;
        Ok(s)
    }

    /// Fetch a single full (uncompacted) `TurnItem` by ID for lazy row expansion.
    /// Reads only the matching item row directly from SQLite when the session is
    /// cold instead of hydrating its entire `Projection` into `self.inner.live`.
    pub async fn get_item(&self, id: &Id, item_id: &Id) -> Result<TurnItem> {
        let res =
            otto_telemetry::context::measure_result("threads.get_item", async {
                if let Some(entry) = self.inner.live.get(id) {
                    let live = Arc::clone(entry.value());
                    drop(entry);
                    let mut st = live.lock();
                    flush_held(&self.inner, &live, &mut st);
                    return st.proj.items.get(item_id).cloned().ok_or_else(|| {
                        Error::NotFound(format!("turn item '{item_id}' not found"))
                    });
                }
                let Some(payload) = self.inner.repo.entity_payload(id, K_ITEM, item_id).await?
                else {
                    return Err(Error::NotFound(format!("turn item '{item_id}' not found")));
                };
                serde_json::from_str::<TurnItem>(&payload)
                    .map_err(|e| Error::Internal(format!("bad runtime item '{item_id}': {e}")))
            })
            .await;
        res
    }

    /// Whether the spawned process got ready (`false` = it exited first).
    async fn wait_started(&self, live: &Arc<Live>) -> bool {
        let deadline = Instant::now() + self.inner.config.start_wait;
        loop {
            {
                let st = live.lock();
                let Some(proc) = &st.proc else {
                    return false;
                };
                if !proc.handshake_pending {
                    return true;
                }
            }
            if Instant::now() >= deadline {
                return true; // slow, not refused: the next prompt finds out
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Add a `system_notice` to the timeline (in the running turn, if any) —
    /// the daemon telling the person something about the thread. Refused on
    /// a closed session (reopen it first).
    pub async fn notice(&self, id: &Id, message: &str) -> Result<()> {
        let message = message.trim();
        if message.is_empty() {
            return Err(Error::Invalid("notice text is empty".into()));
        }
        let live = self.live(id).await?;
        let mut st = live.lock();
        if st.session.status == RuntimeSessionStatus::Closed {
            return Err(Error::Conflict("the session is closed".into()));
        }
        let mut n = item(
            new_id(),
            TurnItemStatus::Completed,
            None,
            TurnItemKind::SystemNotice {
                message: message.to_string(),
                task_settlement: None,
            },
        );
        n.turn_id = st.turn.as_ref().map(|t| t.id.clone());
        upsert_item(&self.inner, &live, &mut st, n);
        Ok(())
    }

    /// Delete the session: close it (stopping its agent), then remove its
    /// row, its projection and its attachments. Not undoable.
    pub async fn delete(&self, id: &Id) -> Result<()> {
        let closed = self.close(id).await?;
        self.flush(id).await;
        self.inner.live.remove(id);
        self.inner.repo.delete(id).await?;
        let _ = tokio::fs::remove_dir_all(self.attachments(id)).await;
        // Notify every connected UI client so the sidebar drops the thread
        // immediately without needing a manual refresh.
        self.inner.host.publish(
            &closed,
            Arc::new(RuntimeEvent {
                session_id: closed.id.clone(),
                sequence: closed.last_sequence.saturating_add(1),
                ts: Utc::now(),
                body: RuntimeEventBody::SessionDeleted,
            }),
        );
        Ok(())
    }

    // ---- replay -----------------------------------------------------------

    /// The events after `after_sequence`, or a snapshot when the ring no
    /// longer holds them or they exceed T3 Code's replay limits.
    pub async fn replay(&self, id: &Id, after_sequence: u64) -> Result<RuntimeReplay> {
        let out = {
            let live = self.live(id).await?;
            let _ = poll_driver_sideband(&self.inner, &live, None).await;
            let fast = {
                let mut st = live.lock();
                flush_held(&self.inner, &live, &mut st);
                let last_sequence = st.next_seq - 1;
                if after_sequence >= last_sequence {
                    Ok(Some(RuntimeReplay::Events {
                        events: Vec::new(),
                        last_sequence,
                    }))
                } else if let Some(events) =
                    st.ring
                        .replayable(after_sequence, MAX_REPLAY_EVENTS, MAX_REPLAY_BYTES)
                {
                    Ok(Some(RuntimeReplay::Events {
                        events,
                        last_sequence,
                    }))
                } else {
                    // Under the same lock as `last_sequence`: an event emitted
                    // in between would sit in the snapshot AND be replayed
                    // after it (a doubled `command_output.delta`). Capture
                    // under the lock, then sort/shape outside it (Codex #50).
                    Err((last_sequence, st.proj.capture_full(false)))
                }
            };
            match fast {
                Ok(Some(r)) => r,
                Ok(None) => unreachable!(),
                Err((last_sequence, raw)) => RuntimeReplay::Snapshot {
                    snapshot_sequence: last_sequence,
                    snapshot: Box::new(raw.into_snapshot()),
                },
            }
        };
        Ok(out)
    }

    /// Wait until every queued DB write of `id` landed (tests, shutdown).
    pub async fn flush(&self, id: &Id) {
        if let Err(e) = self.flush_result(id).await {
            tracing::warn!(session = %id, "agent runtime flush failed: {e}");
        }
    }

    /// Wait until every queued DB write of `id` landed, propagating any
    /// persistence failure observed before the flush barrier.
    pub async fn flush_result(&self, id: &Id) -> Result<()> {
        if let Some(live) = self.inner.live.get(id).map(|l| Arc::clone(l.value())) {
            let (tx, rx) = oneshot::channel();
            live.persist
                .send(PersistOp::Flush(tx))
                .map_err(|_| Error::Internal("agent runtime persister stopped".into()))?;
            match rx.await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => return Err(Error::Internal(err)),
                Err(_) => return Err(Error::Internal("agent runtime persister stopped".into())),
            }
        }
        Ok(())
    }
}

const TURN_RUNNING: &str = "a turn is already running";

/// A stored `queue` row holds a message a person queued (a child thread's
/// reply carries `wake`).
fn has_person_entry_raw(row: &otto_state::RawRuntimeEntityRow) -> bool {
    serde_json::from_str::<Vec<QueuedRecord>>(&row.payload_json)
        .is_ok_and(|q| q.iter().any(|r| r.wake.is_none()))
}

fn check_can_prompt(st: &State) -> Result<()> {
    mcp_reload::check_pending(st)?;
    if st.session.status == RuntimeSessionStatus::Closed {
        return Err(Error::Conflict("the session is closed".into()));
    }
    if st.turn.is_some() {
        return Err(Error::Conflict(TURN_RUNNING.into()));
    }
    Ok(())
}

/// A thread opened from an embedded one (a PR's or a connection's) keeps the
/// opener's `meta.source` / `meta.origin`, so Threads groups it with its lead
/// and the auto-close sweep treats it alike. A daemon caller's own `source`
/// (a delegated personal agent) is left as it is.
fn inherit_embedded_origin(opener: &RuntimeSession, meta: &mut Option<serde_json::Value>) {
    // An engine thread's sub-thread belongs to its run: hidden from the
    // person's lists, deleted with the step, counted with it.
    let keys: &[&str] = if otto_core::agent_runtime::is_engine_thread(opener.meta.as_ref()) {
        &[
            "source",
            "run_id",
            "node_id",
            "wf_name",
            "review_id",
            "work",
        ]
    } else if otto_core::agent_runtime::is_embedded_thread(opener.meta.as_ref()) {
        &["source", "origin"]
    } else {
        return;
    };
    let Some(from) = opener.meta.as_ref().and_then(|m| m.as_object()) else {
        return;
    };
    let m = meta.get_or_insert_with(|| serde_json::json!({}));
    let Some(o) = m.as_object_mut() else {
        return;
    };
    if o.contains_key("source") {
        return;
    }
    for &key in keys {
        if let Some(v) = from.get(key) {
            o.insert(key.into(), v.clone());
        }
    }
}

/// [`AgentRuntime::close`]'s body, under the caller's prompt lock and the
/// session lock (the auto-close sweep checks idleness under the same locks).
fn close_locked(inner: &Arc<Inner>, live: &Arc<Live>, st: &mut State) -> RuntimeSession {
    if st.session.status == RuntimeSessionStatus::Closed {
        return st.session.clone();
    }
    usage_hook::resume_at::clear_resume_meta(&mut st.session);
    cancel_pending(inner, live, st, CancelReason::Closed);
    client_calls::drop_session(&st.session.id);
    finish_turn(
        inner,
        live,
        st,
        TurnTerminalStatus::Interrupted,
        None,
        Some("the session was closed".into()),
    );
    if let Some(p) = st.proc.take() {
        live.proc_ended.notify_waiters();
        stop_child(p, inner.config.close_grace);
    }
    settle_background(inner, live, st, TurnItemStatus::Interrupted);
    retire(inner, &st.session);
    set_session_status(inner, live, st, ProviderSessionStatus::Stopped, None);
    st.session.status = RuntimeSessionStatus::Closed;
    let _ = live.persist.send(PersistOp::Closed);
    emit(inner, live, st, RuntimeEventBody::SessionClosed);
    st.session.clone()
}

/// Interrupt the running turn (a person's Stop, the stall watchdog): the
/// driver asks the provider to end it; past `interrupt_grace` its process
/// group is killed. `false` when no turn was running.
fn interrupt_turn(inner: &Arc<Inner>, live: &Arc<Live>) -> bool {
    let mut st = live.lock();
    let Some(turn) = st.turn.as_mut() else {
        // A prompt is still starting: its turn stops as soon as it runs.
        if st.starting > 0 {
            st.stop_requested = true;
            return true;
        }
        return false;
    };
    if turn.interrupting {
        return true;
    }
    turn.interrupting = true;
    let turn_id = turn.id.clone();
    cancel_pending(inner, live, &mut st, CancelReason::Interrupt);
    let Some(proc) = st.proc.as_mut() else {
        finish_turn(
            inner,
            live,
            &mut st,
            TurnTerminalStatus::Interrupted,
            None,
            None,
        );
        return true;
    };
    let step = proc.driver.interrupt();
    let (epoch, _) = (proc.epoch, proc.pid);
    apply_step_opts(inner, live, &mut st, step, true, true);
    drop(st);
    let grace = inner.config.interrupt_grace;
    let live = Arc::clone(live);
    tokio::spawn(async move {
        tokio::time::sleep(grace).await;
        let st = live.lock();
        let stuck = st.turn.as_ref().is_some_and(|t| t.id == turn_id)
            && st.proc.as_ref().is_some_and(|p| p.epoch == epoch);
        if stuck {
            tracing::warn!("runtime turn ignored interrupt; killing its process group");
            if let Some(p) = st.proc.as_ref() {
                p.kill_process_group();
            }
        }
    });
    true
}

/// Counts a prompt as starting while it lives (see `State::starting`); the
/// last one out clears a Stop no turn took.
struct Starting(Arc<Live>);

impl Starting {
    fn new(live: &Arc<Live>) -> Self {
        live.lock().starting += 1;
        Self(Arc::clone(live))
    }
}

impl Drop for Starting {
    fn drop(&mut self) {
        let mut st = self.0.lock();
        st.starting = st.starting.saturating_sub(1);
        if st.starting == 0 {
            st.stop_requested = false;
        }
    }
}

/// Spawn a drain of `id`'s queue (no-op when the runtime is gone).
fn kick_queue(inner: &Inner, id: &Id) {
    if let Some(me) = inner.me.upgrade() {
        let rt = AgentRuntime { inner: me };
        let id = id.clone();
        tokio::spawn(async move { rt.drain_queue(&id).await });
    }
}

/// The agent's own name for the conversation replaces the placeholder title
/// (one line, at most 120 characters); a person's rename is never replaced.
fn adopt_title(inner: &Inner, live: &Live, st: &mut State, title: &str) {
    let mut normalized = String::with_capacity(title.len().min(120));
    let mut chars = 0usize;
    for word in title.split_whitespace() {
        if chars > 0 {
            if chars == 120 {
                break;
            }
            normalized.push(' ');
            chars += 1;
        }
        for c in word.chars() {
            if chars == 120 {
                break;
            }
            normalized.push(c);
            chars += 1;
        }
        if chars == 120 {
            break;
        }
    }
    let title = normalized;
    // A CLI that names the conversation after its first prompt (Codex does,
    // verbatim) would name it after Otto's preamble: the placeholder stays.
    if delegation::is_preamble(&title) {
        return;
    }
    if st.session.title_auto && !title.is_empty() && title != st.session.title {
        st.session.title = title.clone();
        let _ = live.persist.send(PersistOp::Title(title));
        let (status, last_error) = current_status(st);
        set_session_status(inner, live, st, status, last_error);
    }
}

/// Read the title the agent wrote into its transcript (off the runtime) and
/// adopt it.
fn probe_title(inner: &Inner, id: &Id, path: PathBuf) {
    let Some(me) = inner.me.upgrade() else {
        return;
    };
    let rt = AgentRuntime { inner: me };
    let id = id.clone();
    tokio::spawn(async move {
        let Ok(Some(title)) = tokio::task::spawn_blocking(move || transcript_title(&path)).await
        else {
            return;
        };
        if let Ok(live) = rt.live(&id).await {
            let mut st = live.lock();
            adopt_title(&rt.inner, &live, &mut st, &title);
        }
    });
}

/// The last `{"type":"ai-title","aiTitle":…}` line of a Claude Code
/// transcript, from its last 64 KB (it re-writes the line as it goes), else
/// its first 64 KB.
fn transcript_title(path: &std::path::Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    const WINDOW: u64 = 64 * 1024;
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let find = |buf: &[u8]| {
        String::from_utf8_lossy(buf)
            .lines()
            .filter(|l| l.contains("\"ai-title\""))
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .filter_map(|v| v.get("aiTitle")?.as_str().map(str::to_string))
            .rfind(|t| !t.trim().is_empty())
    };
    let mut tail = Vec::new();
    f.seek(SeekFrom::Start(len.saturating_sub(WINDOW))).ok()?;
    f.read_to_end(&mut tail).ok()?;
    if let Some(t) = find(&tail) {
        return Some(t);
    }
    if len <= WINDOW {
        return None;
    }
    let mut head = vec![0; WINDOW as usize];
    f.seek(SeekFrom::Start(0)).ok()?;
    f.read_exact(&mut head).ok()?;
    find(&head)
}

/// Persist and publish the queue (`queue.updated`). Returns its sequence.
fn emit_queue(inner: &Inner, live: &Live, st: &mut State) -> u64 {
    let queued_prompts = st.proj.queue.iter().map(QueuedRecord::public).collect();
    let seq = emit(
        inner,
        live,
        st,
        RuntimeEventBody::QueueUpdated { queued_prompts },
    );
    // Records share their prompts (`Arc`): the persister serializes the row.
    let _ = live
        .persist
        .send(PersistOp::Queue(seq, st.proj.queue.clone()));
    seq
}

/// The pump recomputes its deadlines on every output chunk. Look at just
/// the open items, even after thousands of previous turns.
fn has_running_tool(st: &State, turn_id: &str) -> bool {
    st.proj
        .open_item_ids
        .iter()
        .filter_map(|id| st.proj.items.get(id))
        .any(|i| {
            i.turn_id.as_deref() == Some(turn_id)
                && i.status.is_open()
                && matches!(
                    i.kind,
                    TurnItemKind::CommandExecution { .. }
                        | TurnItemKind::DynamicTool { .. }
                        | TurnItemKind::WebSearch { .. }
                        | TurnItemKind::FileChange { .. }
                        | TurnItemKind::Subagent { .. }
                )
        })
}

/// When the running turn counts as stalled, if it can: not while it waits
/// on a person or on background work; longer while one of its tools runs.
fn stall_deadline(st: &State, cfg: &RuntimeConfig) -> Option<Instant> {
    let turn = st.turn.as_ref().filter(|t| !t.interrupting)?;
    if cfg.stall_after.is_zero() || has_pending(st) || !st.session.background_tasks.is_empty() {
        return None;
    }
    let allowance = if turn.client_terminal_waits > 0 || has_running_tool(st, &turn.id) {
        cfg.stall_tool_after.max(cfg.stall_after)
    } else {
        cfg.stall_after
    };
    Some(st.last_activity + allowance)
}

fn mark_stalled(st: &mut State, cfg: &RuntimeConfig, now: Instant) -> bool {
    let Some(due) = stall_deadline(st, cfg).filter(|due| *due <= now) else {
        return false;
    };
    let Some(turn) = st.turn.as_mut() else {
        return false;
    };
    turn.stalled_after = Some(due.duration_since(st.last_activity));
    true
}

/// When an agent-initiated (`origin: agent`) turn whose driver has no protocol
/// turn-end frame (ACP `session/update`) settles after quiet stdout.
fn idle_settle_deadline(st: &State, cfg: &RuntimeConfig) -> Option<Instant> {
    let turn = st
        .turn
        .as_ref()
        .filter(|t| t.origin == TurnOrigin::Agent && !t.interrupting)?;
    if cfg.autonomous_settle.is_zero() || has_pending(st) {
        return None;
    }
    let proc = st.proc.as_ref()?;
    if !proc.driver.needs_idle_turn_settle() {
        return None;
    }
    (!has_running_tool(st, &turn.id)).then(|| st.last_activity + cfg.autonomous_settle)
}

/// Working: a turn (the person's or the agent's own) or background work.
fn claim_personal_chat_work(st: &State) -> Result<Option<otto_core::cancel_signal::InFlightGuard>> {
    if st.personal_chat_work.is_some() || !st.session.meta_flag("personal_agent_chat") {
        return Ok(None);
    }
    let Some(agent_id) = st
        .session
        .meta
        .as_ref()
        .and_then(|meta| meta["personal_agent"].as_str())
    else {
        return Ok(None);
    };
    otto_core::cancel_signal::personal_agent_work()
        .claim(agent_id)
        .map(Some)
        .ok_or_else(|| {
            Error::Conflict("this personal agent is busy with another run or chat".into())
        })
}

fn is_busy(st: &State) -> bool {
    st.turn.is_some() || !st.session.background_tasks.is_empty()
}

/// The provider status once no request is pending: running a turn, ready
/// between turns, stopped without a process.
fn settled_status(st: &State) -> ProviderSessionStatus {
    if st.turn.is_some() {
        ProviderSessionStatus::Running
    } else if st.proc.as_ref().is_some_and(|p| p.handshake_pending) {
        ProviderSessionStatus::Starting
    } else if st.proc.is_some() {
        ProviderSessionStatus::Ready
    } else {
        ProviderSessionStatus::Stopped
    }
}

/// The provider session's current status + error (to re-emit it with a
/// changed background list).
fn current_status(st: &State) -> (ProviderSessionStatus, Option<String>) {
    match st.proj.session.as_ref() {
        Some(p) => (p.status, p.last_error.clone()),
        None => (settled_status(st), None),
    }
}

/// The agent started a turn on its own (`origin: agent`): it runs like a
/// prompted one — Working, Stop interrupts it, prompts wait for its end.
fn open_agent_turn(inner: &Inner, live: &Live, st: &mut State, turn_id: String) {
    if st.turn.is_some() || st.session.status == RuntimeSessionStatus::Closed {
        return;
    }
    match claim_personal_chat_work(st) {
        Ok(Some(work)) => st.personal_chat_work = Some(work),
        Ok(None) => {}
        Err(_) => {
            if let Some(proc) = st.proc.as_ref() {
                proc.interrupt_process_group();
            }
            return;
        }
    }
    let now = Utc::now();
    st.proj.next_turn_ordinal += 1;
    let turn = ProviderTurn {
        id: turn_id.clone(),
        ordinal: st.proj.next_turn_ordinal,
        status: ProviderTurnStatus::Running,
        started_at: Some(now),
        completed_at: None,
        turn_token_usage: None,
        context_used_tokens: None,
        origin: TurnOrigin::Agent,
        input: None,
        model: st.session.model.clone(),
        effort: st.session.effort.clone(),
    };
    st.turn = Some(ActiveTurn {
        id: turn_id,
        origin: TurnOrigin::Agent,
        client_terminal_waits: 0,
        interrupting: false,
        stalled_after: None,
        started_at: Instant::now(),
        first_useful_recorded: false,
    });
    emit(
        inner,
        live,
        st,
        RuntimeEventBody::ProviderTurnUpdated {
            provider_turn: turn,
        },
    );
    let status = if has_pending(st) {
        ProviderSessionStatus::Waiting
    } else {
        ProviderSessionStatus::Running
    };
    set_session_status(inner, live, st, status, None);
    st.session.last_active_at = now;
    st.background_ended_idle_at = None;
}

/// The process (and so its background work) is gone: settle every
/// background subagent or background command still open and clear the list.
fn settle_background(inner: &Inner, live: &Live, st: &mut State, status: TurnItemStatus) {
    let now = Utc::now();
    let bg_item_ids: std::collections::HashSet<String> = st
        .session
        .background_tasks
        .iter()
        .filter_map(|b| b.item_id.clone())
        .collect();
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    let mut open: Vec<TurnItem> = Vec::new();
    for id in st.proj.open_item_ids.iter().chain(bg_item_ids.iter()) {
        if !seen.insert(id.as_str()) {
            continue;
        }
        let Some(i) = st.proj.items.get(id) else {
            continue;
        };
        if i.is_background_open()
            || ((i.status.is_open() || i.is_streaming()) && bg_item_ids.contains(&i.id))
        {
            open.push(i.clone());
        }
    }
    open.sort_by_key(|i| i.ordinal);
    for mut item in open {
        settle_item(&mut item, status, now);
        upsert_item(inner, live, st, item);
    }
    if !st.session.background_tasks.is_empty() {
        st.session.background_tasks.clear();
        let (status, last_error) = current_status(st);
        set_session_status(inner, live, st, status, last_error);
    }
}

fn is_open_bg_item_or_child(st: &State, i: &TurnItem) -> bool {
    if i.is_background_open() {
        return true;
    }
    if st
        .session
        .background_tasks
        .iter()
        .any(|b| b.item_id.as_deref() == Some(i.id.as_str()))
    {
        return true;
    }
    i.parent_item_id.as_deref().is_some_and(|pid| {
        st.held
            .iter()
            .find(|h| h.id == pid)
            .or_else(|| st.proj.items.get(pid))
            .is_some_and(TurnItem::is_background_open)
    })
}

fn has_pending(st: &State) -> bool {
    st.proj
        .requests
        .values()
        .any(|r| r.status == RuntimeRequestStatus::Pending)
}

/// Close stdin (EOF), then SIGTERM and SIGKILL the group after `grace` via the
/// child's exclusive reaper task (so a reaped/recycled PID is never signalled).
fn stop_child(p: Proc, grace: Duration) {
    match p.transport {
        ProcTransport::Direct { stdin, control } => {
            drop(stdin);
            drop(p.driver);
            let _ = control.send(ChildControl::Stop(grace));
        }
        ProcTransport::Held { client, .. } => {
            drop(p.driver);
            tokio::spawn(async move {
                client.shutdown(grace).await;
            });
        }
    }
}

/// Sequence, project, record and publish one event. Returns its sequence.
fn emit(inner: &Inner, live: &Live, st: &mut State, body: RuntimeEventBody) -> u64 {
    // Held streaming text goes out before anything that follows it.
    flush_held(inner, live, st);
    emit_inner(inner, live, st, body, false)
}

fn emit_inner(
    inner: &Inner,
    live: &Live,
    st: &mut State,
    body: RuntimeEventBody,
    already_projected: bool,
) -> u64 {
    let masked = !st.secrets.is_empty();
    let body = if masked {
        mask_secrets(body, &st.secrets)
    } else {
        body
    };
    let seq = st.next_seq;
    st.next_seq += 1;
    if seq >= st.reserved {
        st.reserved = seq + inner.config.seq_reserve;
        let _ = live.persist.send(PersistOp::Reserve(st.reserved));
    }
    let persist_target = if already_projected && !masked {
        None
    } else {
        st.proj.apply(&body, seq)
    };
    outcome::on_event(&mut st.session, &st.proj, &body);
    st.last_runtime_activity = Instant::now();
    // Broadcast: a superseded process pump must not consume the new one's wake.
    live.deadline_changed.notify_waiters();
    let ev = Arc::new(RuntimeEvent {
        session_id: st.session.id.clone(),
        sequence: seq,
        ts: Utc::now(),
        body,
    });
    if let Some((kind, entity_id)) = persist_target {
        let _ = live.persist.send(PersistOp::Event {
            kind,
            entity_id,
            ev: Arc::clone(&ev),
        });
    }
    st.ring.push(Arc::clone(&ev));
    st.session.last_sequence = seq;
    inner.host.publish(&st.session, ev);
    seq
}

use mask::mask_secrets;

/// Map the provider session status onto Otto's session status and emit
/// `provider_session.updated` when it changed.
fn set_session_status(
    inner: &Inner,
    live: &Live,
    st: &mut State,
    status: ProviderSessionStatus,
    last_error: Option<String>,
) {
    if !is_busy(st) {
        st.personal_chat_work = None;
    }
    if st.session.status != RuntimeSessionStatus::Closed {
        st.session.status = match status {
            ProviderSessionStatus::Starting => RuntimeSessionStatus::Starting,
            ProviderSessionStatus::Ready => RuntimeSessionStatus::Idle,
            ProviderSessionStatus::Running => RuntimeSessionStatus::Working,
            ProviderSessionStatus::Waiting => RuntimeSessionStatus::AwaitingPermission,
            ProviderSessionStatus::Stopped | ProviderSessionStatus::Error => {
                RuntimeSessionStatus::Dormant
            }
        };
    }
    let model = st.session.model.clone();
    let cwd = st.session.cwd.clone();
    let background_tasks = st.session.background_tasks.clone();
    let capabilities = Some(st.session.capabilities.clone());
    let title = Some(st.session.title.clone());
    let thread = otto_core::agent_runtime::thread_meta_of(st.session.meta.as_ref());
    let account_id = st.session.account_id().map(str::to_string);
    let prev = st.proj.session.as_ref();
    if prev.is_some_and(|p| {
        p.status == status
            && p.model == model
            && p.access_mode == Some(st.session.access_mode)
            && p.last_error == last_error
            && p.background_tasks == background_tasks
            && p.effort == st.session.effort
            && p.capabilities == capabilities
            && p.title == title
            && p.provider == Some(st.session.provider)
            && p.provider_slug.as_deref() == Some(st.session.provider_slug())
            && p.account_id == account_id
            && p.thread == thread
    }) {
        return;
    }
    attention::on_status(inner, st, status);
    let provider_session = ProviderSession {
        status,
        access_mode: Some(st.session.access_mode),
        effort: st.session.effort.clone(),
        cwd,
        model,
        updated_at: Utc::now(),
        last_error,
        background_tasks,
        capabilities,
        title,
        provider: Some(st.session.provider),
        provider_slug: Some(st.session.provider_slug().into()),
        account_id,
        thread,
    };
    emit(
        inner,
        live,
        st,
        RuntimeEventBody::ProviderSessionUpdated { provider_session },
    );
}

/// Append a streaming text delta in place (O(delta)), only snapshotting a
/// `TurnItem` when the coalesce window flushes or on the first chunk of a window.
#[allow(clippy::too_many_arguments)]
fn apply_text_delta(
    inner: &Inner,
    live: &Live,
    st: &mut State,
    item_id: String,
    message_id: Option<String>,
    reasoning: bool,
    delta: String,
    started_at: chrono::DateTime<Utc>,
) {
    let now_utc = Utc::now();
    // Fast path: item is already coalescing in `st.held` — append in place with zero full-text clone!
    if let Some(held) = st.held.iter_mut().find(|h| h.id == item_id) {
        match &mut held.kind {
            TurnItemKind::AssistantMessage {
                text, streaming, ..
            }
            | TurnItemKind::Reasoning { text, streaming } => {
                text.push_str(&delta);
                *streaming = true;
                held.status = TurnItemStatus::Running;
                held.completed_at = None;
                held.updated_at = now_utc;
                return;
            }
            _ => {}
        }
    }
    let window = inner.config.stream_coalesce;
    // Fast path (Codex #51): when no secret masking is active and the item is
    // already projected as a streaming assistant/reasoning message, append
    // directly into `st.proj.items` in place with incremental byte/newline
    // accounting — zero full-string clones while coalescing, and only a single
    // clone for the outbound event on flush (no re-apply / line rescan).
    if st.secrets.is_empty() && st.proj.append_streaming_text(&item_id, &delta, now_utc) {
        let now = Instant::now();
        if !window.is_zero() {
            let recent = st
                .stream_emitted
                .get(&item_id)
                .is_some_and(|t| now.duration_since(*t) < window);
            if recent {
                if !st.held_delta_ids.iter().any(|id| id == &item_id) {
                    st.held_delta_ids.push(item_id);
                }
                return;
            }
        }
        st.held_delta_ids.retain(|id| id != &item_id);
        flush_held(inner, live, st);
        st.stream_emitted.insert(item_id.clone(), now);
        if let Some(turn_item) = st.proj.items.get(&item_id).cloned() {
            emit_inner(
                inner,
                live,
                st,
                RuntimeEventBody::TurnItemUpdated { turn_item },
                true,
            );
        }
        return;
    }
    if let Some(existing) = st.proj.items.get(&item_id) {
        let mut next = existing.clone();
        match &mut next.kind {
            TurnItemKind::AssistantMessage {
                text, streaming, ..
            }
            | TurnItemKind::Reasoning { text, streaming } => {
                text.push_str(&delta);
                *streaming = true;
            }
            _ => {
                next.kind = if reasoning {
                    TurnItemKind::Reasoning {
                        text: delta,
                        streaming: true,
                    }
                } else {
                    TurnItemKind::AssistantMessage {
                        message_id: message_id.unwrap_or_else(|| item_id.clone()),
                        text: delta,
                        streaming: true,
                    }
                };
            }
        }
        next.status = TurnItemStatus::Running;
        next.completed_at = None;
        next.updated_at = now_utc;
        if !window.is_zero() {
            let now = Instant::now();
            let recent = st
                .stream_emitted
                .get(&item_id)
                .is_some_and(|t| now.duration_since(*t) < window);
            if recent {
                st.held.push(next);
                live.deadline_changed.notify_waiters();
                return;
            }
        }
        upsert_item(inner, live, st, next);
        return;
    }
    let kind = if reasoning {
        TurnItemKind::Reasoning {
            text: delta,
            streaming: true,
        }
    } else {
        TurnItemKind::AssistantMessage {
            message_id: message_id.unwrap_or_else(|| item_id.clone()),
            text: delta,
            streaming: true,
        }
    };
    let mut it = item(item_id, TurnItemStatus::Running, None, kind);
    it.started_at = Some(started_at);
    it.turn_id = st.turn.as_ref().map(|t| t.id.clone());
    upsert_item(inner, live, st, it);
}

/// Upsert a turn item: new items get the next ordinal, known ones keep theirs.
/// Emit every held streaming upsert now (in the order first held).
fn flush_held(inner: &Inner, live: &Live, st: &mut State) {
    if st.held.is_empty() && st.held_delta_ids.is_empty() && st.held_cmd_output.is_empty() {
        return;
    }
    let now = Instant::now();
    for id in std::mem::take(&mut st.held_delta_ids) {
        if let Some(turn_item) = st.proj.items.get(&id).cloned() {
            st.stream_emitted.insert(id, now);
            emit_inner(
                inner,
                live,
                st,
                RuntimeEventBody::TurnItemUpdated { turn_item },
                true,
            );
        }
    }
    for item in std::mem::take(&mut st.held) {
        st.stream_emitted.insert(item.id.clone(), now);
        emit_inner(
            inner,
            live,
            st,
            RuntimeEventBody::TurnItemUpdated { turn_item: item },
            false,
        );
    }
    for (item_id, chunk, _) in std::mem::take(&mut st.held_cmd_output) {
        st.cmd_stream_emitted.insert(item_id.clone(), now);
        emit_inner(
            inner,
            live,
            st,
            RuntimeEventBody::CommandOutputDelta { item_id, chunk },
            false,
        );
    }
}

fn upsert_item(inner: &Inner, live: &Live, st: &mut State, mut item: TurnItem) {
    let now_utc = Utc::now();
    if let Some(prior) = st
        .held
        .iter()
        .find(|h| h.id == item.id)
        .or_else(|| st.proj.items.get(&item.id))
    {
        if prior.started_at.is_some() {
            item.started_at = prior.started_at;
        } else if item.started_at.is_none() {
            item.started_at = Some(now_utc);
        }
        if item.status.is_open() {
            item.completed_at = None;
        } else if !prior.status.is_open() && prior.completed_at.is_some() {
            item.completed_at = prior.completed_at;
        } else if item.completed_at.is_none() {
            item.completed_at = prior.completed_at.or(Some(now_utc));
        }
    } else {
        if item.started_at.is_none() {
            item.started_at = Some(now_utc);
        }
        if item.status.is_open() {
            item.completed_at = None;
        } else if item.completed_at.is_none() {
            item.completed_at = Some(now_utc);
        }
    }
    // Superseded: the newer state of a held item replaces it.
    st.held.retain(|h| h.id != item.id);
    st.held_delta_ids.retain(|id| id != &item.id);
    let window = inner.config.stream_coalesce;
    let coalesce_eligible = item.is_streaming()
        || (item.status.is_open()
            && matches!(item.kind, TurnItemKind::Subagent { .. })
            && st.proj.items.contains_key(&item.id));
    if coalesce_eligible && !window.is_zero() {
        let now = Instant::now();
        let recent = st
            .stream_emitted
            .get(&item.id)
            .is_some_and(|t| now.duration_since(*t) < window);
        if recent && st.proj.items.contains_key(&item.id) {
            item.ordinal = st.proj.items[&item.id].ordinal;
            item.updated_at = now_utc;
            st.held.push(item);
            live.deadline_changed.notify_waiters();
            return;
        }
        st.stream_emitted.insert(item.id.clone(), now);
    } else {
        st.stream_emitted.remove(&item.id);
    }
    item.ordinal = match st.proj.items.get(&item.id) {
        Some(existing) => existing.ordinal,
        // A confirmed steer reserves its slot before releasing the lock.
        None if item.ordinal != 0 => item.ordinal,
        None => {
            st.proj.next_item_ordinal += 1;
            st.proj.next_item_ordinal
        }
    };
    item.updated_at = now_utc;
    let settled_subagent =
        matches!(item.kind, TurnItemKind::Subagent { .. }) && !item.status.is_open();
    let parent_id = settled_subagent.then(|| item.id.clone());
    let parent_status = item.status;
    emit(
        inner,
        live,
        st,
        RuntimeEventBody::TurnItemUpdated { turn_item: item },
    );
    if let Some(pid) = parent_id {
        settle_children_of(inner, live, st, &pid, parent_status, now_utc);
    }
}

fn settle_children_of(
    inner: &Inner,
    live: &Live,
    st: &mut State,
    parent_id: &str,
    status: TurnItemStatus,
    now: chrono::DateTime<Utc>,
) {
    let mut child_map: HashMap<Id, TurnItem> = HashMap::new();
    if let Some(child_ids) = st.proj.children_by_parent.get(parent_id) {
        for cid in child_ids {
            if cid == parent_id {
                continue;
            }
            let Some(i) = st.proj.items.get(cid) else {
                continue;
            };
            if i.status.is_open() || i.is_streaming() {
                child_map.insert(i.id.clone(), i.clone());
            }
        }
    }
    for h in &st.held {
        if h.id != parent_id
            && h.parent_item_id.as_deref() == Some(parent_id)
            && (h.status.is_open() || h.is_streaming())
        {
            child_map.insert(h.id.clone(), h.clone());
        }
    }
    if child_map.is_empty() {
        return;
    }
    let mut children: Vec<TurnItem> = child_map.into_values().collect();
    children.sort_by_key(|i| i.ordinal);
    for mut child in children {
        settle_item(&mut child, status, now);
        upsert_item(inner, live, st, child);
    }
}

fn settle_item(item: &mut TurnItem, status: TurnItemStatus, now: chrono::DateTime<Utc>) {
    if item.started_at.is_none() {
        item.started_at = Some(now);
    }
    if item.status.is_open() {
        // A first message still waiting on a refused startup control was
        // never sent. A steer can already be in flight without an ack.
        item.status = if item.status == TurnItemStatus::Pending
            && matches!(item.kind, TurnItemKind::UserMessage { .. })
        {
            if status == TurnItemStatus::Failed && item.id.ends_with(":user") {
                item.error = Some(
                    "This message was not sent. Check the provider error before retrying.".into(),
                );
                TurnItemStatus::Failed
            } else {
                TurnItemStatus::Interrupted
            }
        } else {
            status
        };
        item.completed_at = Some(now);
    } else if item.completed_at.is_none() {
        item.completed_at = Some(now);
    }
    match &mut item.kind {
        TurnItemKind::AssistantMessage { streaming, .. }
        | TurnItemKind::Reasoning { streaming, .. } => {
            *streaming = false;
        }
        _ => {}
    }
}

fn resolve_request(
    inner: &Inner,
    live: &Live,
    st: &mut State,
    request_id: &str,
    status: RuntimeRequestStatus,
    decision: Option<ApprovalDecision>,
    cancel_reason: Option<CancelReason>,
) {
    let Some(mut req) = st.proj.requests.get(request_id).cloned() else {
        return;
    };
    let now = Utc::now();
    req.status = status;
    req.resolved_at = Some(now);
    req.decision = decision;
    req.cancel_reason = cancel_reason;
    req.resolved_by = (status == RuntimeRequestStatus::Resolved)
        .then(|| unattended::take_resolver(live, request_id))
        .flatten();
    emit(
        inner,
        live,
        st,
        RuntimeEventBody::RuntimeRequestUpdated {
            runtime_request: req,
        },
    );
    let item = st
        .proj
        .request_items
        .get(request_id)
        .and_then(|iid| st.proj.items.get(iid))
        .cloned();
    if let Some(mut item) = item {
        let s = if status == RuntimeRequestStatus::Resolved {
            TurnItemStatus::Completed
        } else {
            TurnItemStatus::Cancelled
        };
        settle_item(&mut item, s, now);
        if let TurnItemKind::ApprovalRequest {
            cancel_reason: r, ..
        } = &mut item.kind
        {
            *r = cancel_reason;
        }
        upsert_item(inner, live, st, item);
    }
}

fn cancel_pending(inner: &Inner, live: &Live, st: &mut State, reason: CancelReason) {
    let mut ids: Vec<Id> = st
        .proj
        .requests
        .values()
        .filter(|r| r.status == RuntimeRequestStatus::Pending)
        .map(|r| r.id.clone())
        .collect();
    ids.sort();
    for id in ids {
        resolve_request(
            inner,
            live,
            st,
            &id,
            RuntimeRequestStatus::Cancelled,
            None,
            Some(reason),
        );
    }
}

/// End the running turn: cancel its requests, settle its open items, set the
/// turn's terminal status, turn a failure into an `error` item (T3 Code's
/// ingestor does the same), emit `turn.terminal`.
fn finish_turn(
    inner: &Inner,
    live: &Live,
    st: &mut State,
    status: TurnTerminalStatus,
    failure: Option<ProviderFailure>,
    reason: Option<String>,
) {
    let Some(active) = st.turn.take() else {
        return;
    };
    st.session.last_active_at = Utc::now();
    let reason = if active.stalled_after.is_some() {
        Some("stalled".to_string())
    } else {
        reason
    };
    // Settle what the client saw last: the held text first.
    flush_held(inner, live, st);
    cancel_pending(inner, live, st, CancelReason::Agent);
    let now = Utc::now();
    let mut open: Vec<TurnItem> = st
        .proj
        .open_item_ids
        .union(&st.proj.streaming_ids)
        .filter_map(|id| st.proj.items.get(id))
        .filter(|i| {
            (i.turn_id.as_deref() == Some(active.id.as_str()) || i.turn_id.is_none())
                && (i.status.is_open() || i.is_streaming())
                && !is_open_bg_item_or_child(st, i)
        })
        .cloned()
        .collect();
    open.sort_by_key(|i| i.ordinal);
    for mut item in open {
        settle_item(&mut item, status.item_status(), now);
        upsert_item(inner, live, st, item);
    }
    if let Some(mut turn) = st.proj.turns.get(&active.id).cloned() {
        turn.status = status.turn_status();
        turn.completed_at = Some(now);
        usage_hook::record_settled_turn(inner, st, &turn);
        emit(
            inner,
            live,
            st,
            RuntimeEventBody::ProviderTurnUpdated {
                provider_turn: turn,
            },
        );
    }
    if let Some(f) = &failure {
        upsert_item(
            inner,
            live,
            st,
            TurnItem {
                id: format!("{}:error", active.id),
                turn_id: Some(active.id.clone()),
                ordinal: 0,
                status: TurnItemStatus::Failed,
                title: None,
                started_at: Some(now),
                completed_at: Some(now),
                updated_at: now,
                error: None,
                parent_item_id: None,
                detail_omitted: false,
                kind: TurnItemKind::Error { failure: f.clone() },
            },
        );
    }
    emit(
        inner,
        live,
        st,
        RuntimeEventBody::TurnTerminal {
            turn_id: active.id.clone(),
            status,
            failure,
            reason,
        },
    );
    if st.held.is_empty() && st.held_delta_ids.is_empty() && st.held_cmd_output.is_empty() {
        st.stream_emitted.clear();
        st.cmd_stream_emitted.clear();
    }
    children::on_turn_end(inner, st, &active.id, status);
    if let Some(after) = active.stalled_after {
        let mins = after.as_secs() / 60;
        let elapsed = if mins > 0 {
            format!(" for about {mins} min")
        } else {
            String::new()
        };
        let mut n = item(
            format!("{}:stalled", active.id),
            TurnItemStatus::Interrupted,
            None,
            TurnItemKind::SystemNotice {
                message: format!(
                    "Stopped: the agent showed no progress{elapsed}. \
                     Send a message to continue."
                ),
                task_settlement: None,
            },
        );
        n.turn_id = Some(active.id.clone());
        upsert_item(inner, live, st, n);
    }
    let next = if st.proc.is_some() {
        ProviderSessionStatus::Ready
    } else {
        ProviderSessionStatus::Stopped
    };
    set_session_status(inner, live, st, next, None);
    // OT-04.11: If a turn requested an effort level and the provider finished
    // without emitting `EffortApplied`, record it as unacknowledged.
    if let Some(ack_rec) = st.reasoning_acks.get_mut(&active.id) {
        if ack_rec.status == provider_negotiation::ReasoningAckStatus::PendingAcknowledgement {
            provider_negotiation::mark_reasoning_unacknowledged(
                ack_rec,
                false,
                "provider completed turn without acknowledging effort",
            );
        }
    }
    // OT-04.23: If the turn ended before any useful output, record an error/cancelled
    // latency sample attributed to the session's provider & isolated account.
    if !active.first_useful_recorded {
        let elapsed_ms = active.started_at.elapsed().as_millis() as u64;
        let outcome = if status == TurnTerminalStatus::Interrupted {
            provider_negotiation::ResponseSampleOutcome::Cancelled
        } else {
            provider_negotiation::ResponseSampleOutcome::Error
        };
        inner
            .governance
            .record_latency_sample(provider_negotiation::FirstUsefulResponseSample {
                provider: st.session.provider_slug().to_string(),
                account_id: st.session.account_id().map(str::to_string),
                model: st.session.model.clone(),
                ttfr_ms: elapsed_ms,
                outcome,
                recorded_at_ms: now.timestamp_millis(),
            });
    }
    // OT-04.26: Clear any unacknowledged pending live model switch when the turn
    // finishes without acknowledgement (never committing an unacked model).
    if !st.proc.as_ref().is_some_and(|p| p.driver.retrying_model()) {
        st.pending_model_switch = None;
    }
    // Resolve failed deliveries and prerequisites before waking the next prompt.
    drain::finish_queued_turn(inner, live, st, &active.id, status);
    if !st.proj.queue.is_empty() {
        kick_queue(inner, &st.session.id);
    }
}

fn coalesce_command_output(inner: &Inner, live: &Live, st: &mut State, item_id: Id, chunk: String) {
    const CMD_COALESCE_MAX_BYTES: usize = 16 * 1024;
    let window = inner.config.stream_coalesce;
    if window.is_zero() {
        emit(
            inner,
            live,
            st,
            RuntimeEventBody::CommandOutputDelta { item_id, chunk },
        );
    } else if let Some((_, buf, _)) = st
        .held_cmd_output
        .iter_mut()
        .find(|(id, _, _)| id == &item_id)
    {
        buf.push_str(&chunk);
        if buf.len() >= CMD_COALESCE_MAX_BYTES {
            flush_held(inner, live, st);
        }
    } else {
        let now = Instant::now();
        let recent = st
            .cmd_stream_emitted
            .get(&item_id)
            .is_some_and(|t| now.duration_since(*t) < window);
        if recent && chunk.len() < CMD_COALESCE_MAX_BYTES {
            st.held_cmd_output.push((item_id, chunk, now));
        } else {
            st.cmd_stream_emitted.insert(item_id.clone(), now);
            emit(
                inner,
                live,
                st,
                RuntimeEventBody::CommandOutputDelta { item_id, chunk },
            );
        }
    }
}

/// Poll the driver's off-lock sideband session log (`agy`, `grok`, `gemini`,
/// `opencode`, or `OTTO_ACP_SIDEBAND_FILE`) and feed any new step payload into
/// [`StructuredDriver::on_sideband`]. Returns `true` when unread data remains.
async fn poll_driver_sideband(inner: &Inner, live: &Live, expected_epoch: Option<u64>) -> bool {
    let (epoch, poll) = {
        let st = live.lock();
        let Some(proc) = st.proc.as_ref() else {
            return false;
        };
        if expected_epoch.is_some_and(|e| proc.epoch != e) {
            return false;
        }
        let Some(poll) = proc.driver.sideband_poll() else {
            return false;
        };
        (proc.epoch, poll)
    };

    otto_telemetry::context::measure("threads.sideband_poll", async {
        let (Some(payload), has_more) = crate::acp_sideband::io::fetch_sideband(&poll).await else {
            return false;
        };

        let mut st = live.lock();
        let Some(proc) = st.proc.as_mut() else {
            return false;
        };
        if proc.epoch != epoch {
            return false;
        }
        let step = proc.driver.on_sideband(payload);
        if !step.events.is_empty() || !step.writes.is_empty() || step.signal.is_some() {
            apply_step(inner, live, &mut st, step);
        } else {
            held_proc::flush_dirty_checkpoint(&mut st);
        }
        has_more
    })
    .await
}

pub(super) fn record_claude_stdout_line(claude_login: &Option<Option<PathBuf>>, line: &str) {
    if let Some(dir) = claude_login {
        otto_usage::limits::record_claude_line(dir.as_deref(), line, Utc::now());
    }
}

pub(super) fn dispatch_child_stdout(
    inner: &Inner,
    live: &Live,
    st: &mut State,
    line_or_overlong: std::result::Result<&str, usize>,
    sync_checkpoint: bool,
) {
    let step = match line_or_overlong {
        Ok(line) => {
            let Some(proc) = st.proc.as_mut() else {
                return;
            };
            proc.driver.on_line_streaming(line)
        }
        Err(n) => DriverStep {
            events: vec![DriverEvent::Error(ProviderFailure {
                class: "protocol_error".into(),
                message: format!("dropped an agent output line of {n} bytes"),
                code: None,
                retryable: None,
            })],
            ..DriverStep::default()
        },
    };
    apply_step_opts(inner, live, st, step, false, sync_checkpoint);
}

/// Whether a loaded thread may leave memory: nothing runs, starts, waits on
/// the person, streams or is queued, and it is closed, released or failed — or,
/// with `quiet` (the minute's sweep), any entry with no agent process that
/// emitted nothing for that long: one no process ran for in this daemon life
/// (a read or a rename after a restart) or whose agent exited cleanly. Secrets
/// are only needed while a live process is running and are cleared on eviction.
fn evictable(st: &State, quiet: Option<Duration>) -> bool {
    if st.proc.is_some()
        || st.turn.is_some()
        || st.starting > 0
        || !st.held.is_empty()
        || !st.held_delta_ids.is_empty()
        || !st.held_cmd_output.is_empty()
        || has_pending(st)
    {
        return false;
    }
    if st.session.status == RuntimeSessionStatus::Closed {
        return true;
    }
    st.proj.queue.is_empty()
        && (st.released
            || quiet.is_some_and(|q| st.last_runtime_activity.elapsed() >= q)
            || st.proj.session.as_ref().is_some_and(|p| {
                p.status == ProviderSessionStatus::Error
                    || (p.status == ProviderSessionStatus::Stopped && p.last_error.is_some())
            }))
}

pub(super) async fn evict_if_dead_after_flush(inner: &Arc<Inner>, id: &Id) {
    evict_after_flush(inner, id, None).await;
}

/// Drop `id` when [`evictable`] and nothing else holds it (so nothing can
/// queue a write after the check), then wait for its queued DB writes under
/// its load lock: nobody loads it again (with a second DB writer) before
/// they landed. The one way an entry leaves the live map.
pub(super) async fn evict_after_flush(inner: &Arc<Inner>, id: &Id, quiet: Option<Duration>) {
    async fn flush(persist: &PersistSender) {
        let (tx, rx) = oneshot::channel();
        if persist.send(PersistOp::Flush(tx)).is_ok() {
            let _ = rx.await;
        }
    }
    // Flushed first even when a holder keeps it loaded: a list reads the DB
    // row once another evictor (the pump's end) dropped the entry, so a Close
    // must have landed by the time it returns.
    let Some(persist) = inner.live.get(id).and_then(|e| {
        let l = e.value();
        evictable(&l.lock(), quiet).then(|| l.persist.clone())
    }) else {
        return;
    };
    flush(&persist).await;
    drop(persist);
    let _loading = inner.loading.lock(id).await;
    if let Some((_, live)) = inner.live.remove_if(id, |_, l| {
        Arc::strong_count(l) == 1 && evictable(&l.lock(), quiet)
    }) {
        live.lock().secrets.clear();
        flush(&live.persist).await; // what was queued since
    }
}

/// Feed one child's messages to its driver until it exits.
async fn pump(
    inner: Arc<Inner>,
    live: Arc<Live>,
    sid: Id,
    epoch: u64,
    rx: mpsc::Receiver<ChildMsg>,
    claude_login: Option<Option<PathBuf>>,
) {
    pump_inner(&inner, &live, epoch, rx, claude_login).await;
    drop(live);
    evict_if_dead_after_flush(&inner, &sid).await;
}

async fn pump_inner(
    inner: &Arc<Inner>,
    live: &Arc<Live>,
    epoch: u64,
    mut rx: mpsc::Receiver<ChildMsg>,
    claude_login: Option<Option<PathBuf>>,
) {
    let window = inner.config.stream_coalesce;
    let mut next_sideband: Option<Instant> = None;
    loop {
        // Register before reading state, so a change between the snapshot and
        // select cannot leave an idle pump waiting indefinitely on child output.
        let changed = live.deadline_changed.notified();
        tokio::pin!(changed);
        changed.as_mut().enable();
        let due = {
            let st = live.lock();
            if st.proc.as_ref().map(|p| p.epoch) != Some(epoch) {
                return; // closed or superseded
            }
            let sideband_iv = st
                .proc
                .as_ref()
                .and_then(|p| p.driver.sideband_poll())
                .map(|s| s.interval);
            match sideband_iv {
                Some(iv) => {
                    let target = Instant::now() + iv;
                    next_sideband = Some(match next_sideband {
                        Some(prev) => prev.min(target),
                        None => target,
                    });
                }
                None => {
                    next_sideband = None;
                }
            }
            let held = st.held_deadline(window);
            let settle = idle_settle_deadline(&st, &inner.config);
            let stall = stall_deadline(&st, &inner.config);
            held.into_iter()
                .chain(settle)
                .chain(stall)
                .chain(next_sideband)
                .min()
        };
        let msg = tokio::select! {
            _ = &mut changed => continue,
            msg = rx.recv() => msg,
            _ = async {
                match due {
                    Some(at) => tokio::time::sleep_until(at.into()).await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                let need_poll = next_sideband.is_some_and(|at| at <= Instant::now()) || {
                    let st = live.lock();
                    idle_settle_deadline(&st, &inner.config)
                        .is_some_and(|at| at <= Instant::now())
                };
                if need_poll {
                    next_sideband = None;
                    for _ in 0..8 {
                        if !poll_driver_sideband(inner, live, Some(epoch)).await {
                            break;
                        }
                    }
                }
                let mut st = live.lock();
                if st.proc.as_ref().map(|p| p.epoch) != Some(epoch) {
                    return; // closed or superseded
                }
                flush_held(inner, live, &mut st);
                let settled = idle_settle_deadline(&st, &inner.config)
                    .is_some_and(|at| at <= Instant::now());
                if settled {
                    if let Some(proc) = st.proc.as_mut() {
                        let step = proc.driver.on_idle_settle();
                        apply_step(inner, live, &mut st, step);
                    }
                    continue;
                }
                if mark_stalled(&mut st, &inner.config, Instant::now()) {
                    tracing::warn!(session = %st.session.id, "runtime turn stalled; stopping it");
                    drop(st);
                    interrupt_turn(inner, live);
                }
                continue;
            }
        };
        let Some(msg) = msg else { break };
        // Claude's plan limits ride `rate_limit_event` frames: recorded
        // passively, outside the session lock (a substring test skips the rest).
        if let ChildMsg::Line(line) = &msg {
            record_claude_stdout_line(&claude_login, line);
        }
        let mut st = live.lock();
        if st.proc.as_ref().map(|p| p.epoch) != Some(epoch) {
            return; // closed or superseded
        }
        match msg {
            ChildMsg::Line(line) => {
                dispatch_child_stdout(inner, live, &mut st, Ok(line.as_str()), true);
            }
            ChildMsg::Overlong(n) => {
                dispatch_child_stdout(inner, live, &mut st, Err(n), true);
            }
            ChildMsg::Exited { code, stderr_tail } => {
                if let Some(proc) = st.proc.take() {
                    held_proc::finalize_child_exit(inner, live, &mut st, proc, code, stderr_tail);
                }
                return;
            }
        }
    }
}

/// Revoke what the session's spawn minted, off the session lock.
fn retire(inner: &Arc<Inner>, session: &RuntimeSession) {
    let host = Arc::clone(&inner.host);
    let session = session.clone();
    tokio::spawn(async move { host.retire(&session).await });
}

#[cfg(test)]
#[path = "runtime/ot04_r2_tests.rs"]
mod ot04_r2_tests;

#[cfg(test)]
mod tests {
    include!("runtime_tests.rs");

    #[tokio::test]
    async fn synthetic_board_reconciliation_keeps_provider_activity() {
        let (_dir, _host, rt, session) = dormant_thread().await;
        let live = rt.live(&session.id).await.unwrap();
        let mut st = live.lock();
        let before = std::time::Instant::now() - Duration::from_secs(30);
        st.last_activity = before;
        let mut step = DriverStep::default();
        step.push(DriverEvent::BackgroundTasks(Vec::new()));
        super::swarm_resume::apply_board_update(&rt.inner, &live, &mut st, Vec::new(), step);
        assert_eq!(st.last_activity, before);
    }
}
