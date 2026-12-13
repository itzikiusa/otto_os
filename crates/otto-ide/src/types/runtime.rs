//! Shared wire types for DAP Debugger, Collaborative IDE ("Share with Friends"),
//! and Runtime IDE Plugins. Re-exported from [`crate::types`].

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{IdeGutterKind, IdeRunnerKind, IdeTargetSpec};

#[path = "runtime_debug_fmt.rs"]
mod runtime_debug_fmt;

fn default_true() -> bool {
    true
}

fn default_gutter_kind_test() -> IdeGutterKind {
    IdeGutterKind::Test
}

fn default_runner_custom() -> IdeRunnerKind {
    IdeRunnerKind::Custom
}

// ---------------------------------------------------------------------------
// D. Full DAP Debugger Engine
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeBreakpoint {
    pub path: String,
    pub line: u32,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hit_condition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl Default for IdeBreakpoint {
    fn default() -> Self {
        Self {
            path: String::new(),
            line: 1,
            enabled: true,
            condition: None,
            hit_condition: None,
            log_message: None,
            verified: None,
            message: None,
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeDebugLaunchSpec {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub build_flags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_name: Option<String>,
    /// The line of the test's `test(` call (Playwright selects `file:line`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_line: Option<u32>,
    /// Kotest: debug the spec `program` names (empty) or its container / test at this path
    /// of names, through Gradle or Maven with the debugger attached to the test JVM.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_path: Option<Vec<String>>,
    #[serde(default)]
    pub is_test: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attach_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attach_pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attach_process_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core_file: Option<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inherit_shell_env: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdk_path: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub maven_profiles: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spring_profiles: Vec<String>,
    #[serde(default)]
    pub skip_tests: bool,
    #[serde(default)]
    pub offline: bool,
    /// .NET test debugging: the one target framework to run (`dotnet test -f`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_framework: Option<String>,
    /// Set by Otto on the request of one Debug All step: the run's plan already
    /// built everything, so the step neither rebuilds nor plans again.
    #[serde(skip)]
    pub debug_step: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeStartDebugReq {
    pub target: IdeTargetSpec,
    pub language: String,
    #[serde(default)]
    pub config_id: Option<String>,
    pub launch: IdeDebugLaunchSpec,
    #[serde(default)]
    pub breakpoints: Vec<IdeBreakpoint>,
    #[serde(
        default,
        alias = "projectFolders",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub project_folders: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub maven_profiles: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spring_profiles: Vec<String>,
    #[serde(default)]
    pub skip_tests: bool,
    #[serde(default)]
    pub offline: bool,
    #[serde(default, alias = "breakOnExceptions")]
    pub break_on_exceptions: bool,
    #[serde(default, alias = "confirmProdTargets")]
    pub confirm_prod_targets: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdeDebugState {
    Starting,
    Running,
    Paused,
    Terminated,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeThreadInfo {
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeStackFrame {
    pub id: i64,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub line: u32,
    pub column: u32,
    /// DAP `instructionPointerReference`: where the Disassembly view starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instruction_pointer_reference: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeVariable {
    pub name: String,
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub var_type: Option<String>,
    pub variables_reference: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub indexed_variables: Option<usize>,
    /// DAP `memoryReference`: the variable's address, for the Memory view.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_reference: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeScope {
    pub name: String,
    pub variables_reference: i64,
    #[serde(default)]
    pub variables: Vec<IdeVariable>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeInlineValue {
    pub line: u32,
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeDebugOutputEntry {
    /// `"stdout"` | `"stderr"` | `"console"`.
    pub category: String,
    pub text: String,
    /// Monotonic per-session position (1-based, never reused, survives the
    /// output ring dropping old entries) so a console can clear or key rows
    /// by sequence instead of by array index.
    #[serde(default)]
    pub seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeDebugSessionSnapshot {
    pub id: String,
    #[serde(default)]
    pub revision: u64,
    pub title: String,
    pub language: String,
    pub adapter: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch: Option<IdeDebugLaunchSpec>,
    pub state: IdeDebugState,
    /// Bumped on every stop, so a client can tell two stops on the same line
    /// apart (DAP variable references are valid for one stop only).
    #[serde(default)]
    pub stop_seq: u32,
    pub stopped_reason: Option<String>,
    pub active_thread_id: Option<i64>,
    pub active_frame_id: Option<i64>,
    /// Where execution is stopped: the active thread's top frame with source.
    /// Selecting a caller frame never moves it.
    pub paused_file: Option<String>,
    pub paused_line: Option<u32>,
    /// The frame the person selected (equals the paused location right after a stop).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_frame_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_frame_line: Option<u32>,
    pub threads: Vec<IdeThreadInfo>,
    pub stack_frames: Vec<IdeStackFrame>,
    pub scopes: Vec<IdeScope>,
    pub inline_values: Vec<IdeInlineValue>,
    pub breakpoints: Vec<IdeBreakpoint>,
    pub output: Vec<IdeDebugOutputEntry>,
    pub error: Option<String>,
    /// Machine-readable class of a start failure next to `error`:
    /// `adapter_missing` | `toolchain_missing` | `build_failed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
    /// Toolchain ecosystem the failure is about (`go`, `python`, `rust`, `java`, `node`, `shell`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_ecosystem: Option<String>,
    /// Root of the IDE target the session was launched from, so a client can
    /// re-attach only to its own project's sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_root: Option<String>,
    #[serde(default)]
    pub supports_set_variable: bool,
    /// The adapter can apply code changes to the running program (`hot_swap`).
    #[serde(default)]
    pub supports_hot_swap: bool,
    /// The adapter answers DAP `readMemory` (the Memory view).
    #[serde(default)]
    pub supports_read_memory: bool,
    /// The adapter answers DAP `disassemble` (the Disassembly view).
    #[serde(default)]
    pub supports_disassemble: bool,
    /// Debug All runs: one step per test project / framework or test suite, run
    /// one at a time in this order. Empty for an ordinary session.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<IdeDebugStep>,
    /// Index into `steps` of the step that runs now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_step: Option<u32>,
    /// js-debug sessions: one entry per debugged process (the Playwright
    /// worker, a Karma Chrome page). Empty for every other adapter.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<IdeDebugTarget>,
    /// Bumped only when debugger state (lifecycle, stop, frames, scopes, breakpoints, steps, targets) changes.
    #[serde(default)]
    pub state_version: u64,
    /// Highest `seq` in the session's output stream.
    #[serde(default)]
    pub output_seq: u64,
    /// When true in a delta SSE frame, `output` holds only entries appended since the previous frame.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub output_delta: bool,
    /// When true in a delta SSE frame, `output` was omitted because `output_seq` is unchanged.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub output_omitted: bool,
}

/// One process of a js-debug session ([`IdeDebugSessionSnapshot::targets`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeDebugTarget {
    pub id: String,
    pub name: String,
    /// Stopped: the one in focus, or one waiting for the focus to resume.
    pub paused: bool,
    /// Why the target could not be attached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdeDebugStepState {
    Pending,
    Running,
    Passed,
    Failed,
    NoTests,
    Error,
    Skipped,
}

/// One step of a Debug All run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeDebugStep {
    /// `Api.Tests (net10.0)`, `lib (src/root.zig)`.
    pub label: String,
    pub state: IdeDebugStepState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    /// `42 passed`, `1 of 17 failed`, `no tests`, or why it couldn't start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Up to 5 failed test names.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed_tests: Vec<String>,
    /// What a single-test Debug of a failed test launches: the test project or
    /// the suite's source file, and the .NET target framework.
    pub program: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_framework: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeDebugSessionResp {
    pub session: IdeDebugSessionSnapshot,
}

/// `POST /ide/debug/sessions/{id}/command`: the session, and for `hot_swap` a line for the
/// person saying what was reloaded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeDebugCommandResp {
    pub session: IdeDebugSessionSnapshot,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeDebugSessionsResp {
    pub sessions: Vec<IdeDebugSessionSnapshot>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeSetBreakpointsReq {
    pub breakpoints: Vec<IdeBreakpoint>,
    #[serde(default)]
    pub break_on_exceptions: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdeDebugAction {
    Continue,
    Pause,
    StepOver,
    StepInto,
    StepOut,
    RunToCursor,
    SelectFrame,
    Restart,
    Stop,
    /// Stop without the graceful `terminate`: a short `disconnect` that ends the
    /// debuggee, then Otto's processes for the session are killed (Stop pressed twice).
    Kill,
    /// Debug All: end the current step and start the next one.
    SkipStep,
    /// Java (the built-in JDWP bridge): build again and reload the changed method bodies
    /// into the running JVM (HotSwap). The answer's `notice` says what was reloaded.
    HotSwap,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeDebugCommandReq {
    pub action: IdeDebugAction,
    #[serde(default)]
    pub thread_id: Option<i64>,
    #[serde(default)]
    pub frame_id: Option<i64>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub line: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeDebugVariablesReq {
    pub variables_reference: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeDebugVariablesResp {
    pub variables: Vec<IdeVariable>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeDebugEvaluateReq {
    pub expression: String,
    #[serde(default)]
    pub frame_id: Option<i64>,
    /// `"watch"` | `"repl"` | `"hover"`.
    #[serde(default)]
    pub context: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeDebugEvaluateResp {
    pub result: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub var_type: Option<String>,
    pub variables_reference: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_reference: Option<String>,
}

/// `POST /ide/debug/sessions/{id}/memory`: DAP `readMemory`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeDebugReadMemoryReq {
    pub memory_reference: String,
    #[serde(default)]
    pub offset: i64,
    pub count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeDebugReadMemoryResp {
    /// The address of the first byte read.
    pub address: String,
    /// Base64 bytes (may be shorter than asked: see `unreadable_bytes`).
    pub data: String,
    /// Bytes after `data` that could not be read.
    pub unreadable_bytes: u64,
}

/// `POST /ide/debug/sessions/{id}/disassemble`: DAP `disassemble`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeDebugDisassembleReq {
    pub memory_reference: String,
    /// Instructions before (negative) or after the reference to start at.
    #[serde(default)]
    pub instruction_offset: i64,
    pub instruction_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeDisassembledInstruction {
    pub address: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instruction_bytes: Option<String>,
    pub instruction: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeDebugDisassembleResp {
    pub instructions: Vec<IdeDisassembledInstruction>,
}

/// `GET /ide/debug/processes`: one of the caller's own local processes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeProcessInfo {
    pub pid: u32,
    /// The executable's file name.
    pub name: String,
    /// The full command line.
    pub command: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeProcessListResp {
    pub processes: Vec<IdeProcessInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeDebugSetVariableReq {
    pub variables_reference: i64,
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeDebugSetVariableResp {
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub var_type: Option<String>,
    pub variables_reference: i64,
}

/// `GET /ide/debug/sessions/{id}/port?port=` — an agent launch's `ready_port`.
#[derive(Debug, Clone, Deserialize)]
pub struct IdeDebugPortQuery {
    pub port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeDebugPortResp {
    /// Something accepts TCP on `127.0.0.1` or `[::1]` at that port.
    pub open: bool,
}

// ---------------------------------------------------------------------------
// E. "Share with Friends" Collaborative IDE
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum IdeCollabRole {
    #[default]
    Viewer,
    Editor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeSelectionRange {
    pub anchor: usize,
    pub head: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeCollabPeer {
    pub peer_id: String,
    pub display_name: String,
    pub color: String,
    pub role: IdeCollabRole,
    pub is_host: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_line: Option<u32>,
    #[serde(default)]
    pub selections: Vec<IdeSelectionRange>,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeCollabRoom {
    pub id: String,
    pub title: String,
    pub target: IdeTargetSpec,
    pub host_user_id: String,
    pub default_role: IdeCollabRole,
    pub peers: Vec<IdeCollabPeer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_debug_id: Option<String>,
    pub created_at: String,
    /// `GET /ide/collab/rooms` only, for the caller's own rooms: the invite link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_hash: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeCreateCollabRoomReq {
    pub target: IdeTargetSpec,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub default_role: IdeCollabRole,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeCreateCollabRoomResp {
    pub room: IdeCollabRoom,
    pub invite_token: String,
    pub share_hash: String,
    pub host_peer_id: String,
    pub host_peer_secret: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeCollabRoomsResp {
    pub rooms: Vec<IdeCollabRoom>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeCollabRoleReq {
    pub peer_id: String,
    pub role: IdeCollabRole,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeCollabRoomResp {
    pub room: IdeCollabRoom,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeCollabJoinReq {
    pub display_name: String,
    pub token: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeCollabJoinResp {
    pub peer_id: String,
    pub peer_secret: String,
    pub color: String,
    pub room: IdeCollabRoom,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeSharedBuffer {
    pub content: String,
    pub version: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeCollabStateResp {
    pub room: IdeCollabRoom,
    pub shared_buffers: BTreeMap<String, IdeSharedBuffer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_debug: Option<IdeDebugSessionSnapshot>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeCollabCursorReq {
    pub peer_id: String,
    pub peer_secret: String,
    pub path: String,
    #[serde(default)]
    pub selections: Vec<IdeSelectionRange>,
    pub active_line: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeCollabTextPatch {
    /// Inclusive start offset (UTF-16 code units).
    pub from: usize,
    /// Exclusive end offset (UTF-16 code units).
    pub to: usize,
    /// Replacement text inserted at `[from, to)`.
    pub insert: String,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeCollabEditReq {
    pub peer_id: String,
    pub peer_secret: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default)]
    pub base_version: Option<u64>,
    #[serde(default)]
    pub save: bool,
    /// Optional incremental UTF-16 patches applied against `base_version` when non-empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edits: Vec<IdeCollabTextPatch>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeCollabEditResp {
    pub version: u64,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeCollabDebugActionReq {
    pub peer_id: String,
    pub peer_secret: String,
    pub debug_id: String,
    pub action: IdeDebugAction,
    #[serde(default)]
    pub thread_id: Option<i64>,
    #[serde(default)]
    pub frame_id: Option<i64>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub line: Option<u32>,
    #[serde(default)]
    pub breakpoints: Option<Vec<IdeBreakpoint>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IdeCollabEvent {
    PeerJoined {
        peer: IdeCollabPeer,
        room: IdeCollabRoom,
    },
    PeerLeft {
        peer_id: String,
        room: IdeCollabRoom,
    },
    RoleChanged {
        peer_id: String,
        role: IdeCollabRole,
        room: IdeCollabRoom,
    },
    CursorMoved {
        peer_id: String,
        display_name: String,
        color: String,
        path: String,
        selections: Vec<IdeSelectionRange>,
        active_line: u32,
    },
    BufferUpdated {
        peer_id: String,
        path: String,
        content: String,
        version: u64,
        saved: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sha256: Option<String>,
    },
    BufferPatched {
        peer_id: String,
        path: String,
        base_version: u64,
        version: u64,
        edits: Vec<IdeCollabTextPatch>,
        saved: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sha256: Option<String>,
    },
    DebugUpdated {
        // Boxed: the snapshot is far larger than every other variant (same JSON on the wire).
        session: Box<IdeDebugSessionSnapshot>,
    },
    RoomClosed {
        room_id: String,
    },
}

// ---------------------------------------------------------------------------
// F. Runtime IDE Plugins
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginLanguageSpec {
    pub id: String,
    pub display_name: String,
    #[serde(default)]
    pub extensions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_comment: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub root_markers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginLspServerSpec {
    pub language: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub extensions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub root_markers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginDapAdapterSpec {
    pub language: String,
    pub adapter_name: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_template: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginGutterDetector {
    pub language: String,
    #[serde(default)]
    pub extensions: Vec<String>,
    pub pattern: String,
    #[serde(default = "default_gutter_kind_test")]
    pub kind: IdeGutterKind,
    #[serde(default = "default_runner_custom")]
    pub runner: IdeRunnerKind,
    #[serde(default)]
    pub command_template: String,
    #[serde(default)]
    pub args_template: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label_prefix: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginKeymapBinding {
    pub key: String,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginSnippetSpec {
    pub language: String,
    pub prefix: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginPanelSpec {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdePluginContributions {
    #[serde(default)]
    pub languages: Vec<PluginLanguageSpec>,
    #[serde(default)]
    pub lsp_servers: Vec<PluginLspServerSpec>,
    #[serde(default)]
    pub dap_adapters: Vec<PluginDapAdapterSpec>,
    #[serde(default)]
    pub gutter_detectors: Vec<PluginGutterDetector>,
    #[serde(default)]
    pub keymaps: Vec<PluginKeymapBinding>,
    #[serde(default)]
    pub snippets: Vec<PluginSnippetSpec>,
    #[serde(default)]
    pub panels: Vec<PluginPanelSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdePluginManifest {
    pub slug: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default)]
    pub contributions: IdePluginContributions,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdePluginInfo {
    pub slug: String,
    pub name: String,
    pub version: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    pub enabled: bool,
    pub source: String,
    pub install_path: String,
    pub contributions: IdePluginContributions,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdePluginCatalogEntry {
    pub slug: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub tags: Vec<String>,
    pub installed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdePluginsResp {
    pub plugins: Vec<IdePluginInfo>,
    pub catalog: Vec<IdePluginCatalogEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeInstallPluginReq {
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdePluginResp {
    pub plugin: IdePluginInfo,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeTogglePluginReq {
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeOkResp {
    pub ok: bool,
}
