// TS mirror of crates/otto-ide/src/types* (docs/contracts/api.md § IDE).
// Core target, filesystem, search/replace, toolchains, environments, run/debug,
// collaboration, and runtime IDE plugin contracts.

import type { IdeCodeAction, IdeTextEdit } from './ide-intelligence';

export type IdeTargetKind = 'local' | 'ssh';

export interface IdeTargetSpec {
  kind: IdeTargetKind;
  workspace_id?: string | null;
  root: string;
  connection_id?: string | null;
  connection_name?: string | null;
  additional_roots?: string[];
  project_folders?: string[];
}

export type IdeFsEntryKind = 'dir' | 'file' | 'symlink';

export interface IdeFsEntry {
  name: string;
  path: string;
  kind: IdeFsEntryKind;
  size?: number;
  /** RFC 3339 locally; `ls` text ("Jun 20 12:00") on Remote SSH. */
  mtime?: string | null;
  git_status?: 'M' | 'A' | 'D' | '?' | string | null;
  language?: string | null;
}

export interface IdeFsTreeResp {
  entries_truncated?: boolean;
  truncated?: boolean;
  root: string;
  path: string;
  parent?: string | null;
  target_os?: string;
  target_arch?: string;
  entries: IdeFsEntry[];
}

/** `POST /ide/fs/watch`: one project tree's live-refresh lease (empty `roots` releases it). */
export interface IdeFsWatchReq {
  client_id: string;
  roots: string[];
  dirs: string[];
  /** Files on screen: a change of their content is announced too. */
  files?: string[];
}

export interface IdeFsWatchResp {
  /** The requested roots with a live watcher. */
  watched: string[];
  /** The requested files under one of them (an older daemon sends none). */
  files?: string[];
}

export interface IdeFileReadResp {
  path: string;
  content: string;
  language?: string | null;
  size: number;
  sha256: string;
  binary?: boolean;
  read_only: boolean;
  truncated: boolean;
  line_count: number;
}

export interface IdeFileWriteReq {
  target: IdeTargetSpec;
  path: string;
  content: string;
  expected_sha256?: string | null;
  create_dirs?: boolean;
  allow_overwrite_large?: boolean;
  local_history_enabled?: boolean;
  local_history_retention_days?: number;
}

export interface IdeGitBaseResp {
  in_repo: boolean;
  repo_root?: string | null;
  rel_path?: string | null;
  head_exists: boolean;
  content?: string | null;
  binary: boolean;
  truncated: boolean;
}

export interface IdeFileWriteResp {
  path: string;
  size: number;
  sha256: string;
}

export type IdeFsMutateOp = 'mkdir' | 'create_file' | 'rename' | 'delete' | 'duplicate';

export interface IdeFsMutateReq {
  target: IdeTargetSpec;
  op: IdeFsMutateOp;
  path: string;
  dest_path?: string | null;
  local_history_enabled?: boolean;
  local_history_retention_days?: number;
}

export interface IdeFsMutateResp {
  ok: boolean;
  path: string;
}

export type IdeSearchMode = 'files' | 'text' | 'symbols' | 'all';
export type IdeSearchItemKind = 'file' | 'text' | 'symbol';

export interface IdeSearchReq {
  target: IdeTargetSpec;
  query: string;
  mode: IdeSearchMode;
  case_sensitive?: boolean;
  whole_word?: boolean;
  regex?: boolean;
  file_glob?: string | null;
  scope_path?: string | null;
  limit?: number;
}

export interface IdeSearchItem {
  kind: IdeSearchItemKind;
  path: string;
  line?: number | null;
  column?: number | null;
  preview: string;
  symbol_kind?: string | null;
  container?: string | null;
}

export interface IdeSearchResp {
  items: IdeSearchItem[];
  truncated: boolean;
}

export interface IdeReplaceReq {
  target: IdeTargetSpec;
  query: string;
  replacement: string;
  case_sensitive?: boolean;
  whole_word?: boolean;
  regex?: boolean;
  file_glob?: string | null;
  scope_path?: string | null;
  /** Omit to search the scope. Explicit paths are restricted to scope_path. [] selects no files. */
  paths?: string[];
  dry_run?: boolean;
}

export interface IdeReplacePreview {
  path: string;
  count: number;
  sample_before: string;
  sample_after: string;
}

export interface IdeReplaceResp {
  files_changed: number;
  replacements: number;
  previews: IdeReplacePreview[];
}

export type IdeGutterItemKind = 'test' | 'suite' | 'main' | 'bench';
export type IdeRunnerKind =
  | 'go_test'
  | 'go_run'
  | 'go_build'
  | 'java_junit'
  | 'java_main'
  | 'maven'
  | 'gradle'
  | 'cargo_test'
  | 'cargo_run'
  | 'zig_build'
  | 'zig_run'
  | 'zig_test'
  | 'cmake'
  | 'ctest'
  | 'cpp_run'
  | 'make'
  | 'meson'
  | 'unreal'
  | 'dotnet_build'
  | 'dotnet_run'
  | 'dotnet_test'
  | 'node'
  | 'npm'
  | 'vitest'
  | 'jest'
  | 'playwright'
  | 'karma'
  | 'pytest'
  | 'python'
  | 'shell'
  | 'xcode'
  | 'flutter'
  | 'react_native'
  | 'unity_attach'
  | 'kotest'
  | 'compound'
  | 'custom';

export interface IdeQuickRunSpec {
  runner?: IdeRunnerKind | string;
  command?: string | null;
  args?: string[];
  cwd?: string | null;
  target_path?: string | null;
  test_filter?: string | null;
  test_name?: string | null;
  program?: string | null;
  debug_program?: string | null;
  debug_test_name?: string | null;
  language?: string | null;
  /** Kotest: the names from the spec down to the container or test (empty: the whole spec). */
  test_path?: string[] | null;
}

export interface IdeGutterItem {
  line: number;
  kind: IdeGutterItemKind;
  label: string;
  language: string;
  run_spec: IdeQuickRunSpec;
  /** A one-line note the item's menu shows (why a Kotest spec has no test items). */
  note?: string | null;
}

export interface IdeGutterResp {
  items: IdeGutterItem[];
}

// ── Toolchains, Detected SDKs & OS/Arch SDK Downloader ───────────────────────

export type IdeEcosystem =
  | 'java'
  | 'kotlin'
  | 'go'
  | 'rust'
  | 'zig'
  | 'cpp'
  | 'dotnet'
  | 'node'
  | 'python'
  | 'shell'
  | 'json'
  | 'ios'
  | 'android'
  | 'flutter';
export type IdeInstallComponent = 'sdk' | 'lsp' | 'dap' | 'unity_dap' | 'all';

export interface IdeInstalledSdk {
  id: string;
  version: string;
  path: string;
  source: 'system' | 'otto' | 'local' | string;
  active: boolean;
}

export interface IdeDetectedSdk {
  ecosystem: IdeEcosystem | string;
  name: string;
  subtitle?: string;
  version: string;
  arch?: string;
  home_path?: string;
  bin_path?: string;
  path: string;
  source: string;
  valid?: boolean;
}

export interface IdeToolStatus {
  name: string;
  available: boolean;
  path?: string | null;
  /** What the binary reports (Go tools: the Go it was built with, `go1.22.3`). */
  version?: string | null;
  /** Why it no longer fits the project's toolchain; reinstalling updates it. */
  outdated?: string | null;
}

export interface IdeDownloadableSdk {
  version: string;
  label: string;
  lts: boolean;
  os: string;
  arch: string;
  url: string;
  size_hint?: string | null;
  sha256?: string | null;
}

export interface IdeToolchainEcosystem {
  ecosystem: IdeEcosystem | string;
  display_name: string;
  installed: IdeInstalledSdk[];
  lsp_status: IdeToolStatus;
  dap_status: IdeToolStatus;
  /** .NET on this Mac: the Unity debugger, installed with `component: 'unity_dap'`. */
  unity_dap_status?: IdeToolStatus | null;
  downloadable: IdeDownloadableSdk[];
}

export type IdeInstallJobStatus = 'running' | 'done' | 'error';

export interface IdeInstallJob {
  id: string;
  ecosystem: IdeEcosystem | string;
  component: IdeInstallComponent | string;
  version?: string | null;
  target_os: string;
  target_arch: string;
  status: IdeInstallJobStatus;
  progress_pct: number;
  log_lines: string[];
  installed_path?: string | null;
  error?: string | null;
}

export interface IdeToolchainsResp {
  target_os: string;
  target_arch: string;
  ecosystems: IdeToolchainEcosystem[];
  jobs: IdeInstallJob[];
  detected?: IdeDetectedSdk[];
}

export interface IdeToolchainInstallReq {
  target: IdeTargetSpec;
  ecosystem: IdeEcosystem | string;
  component: IdeInstallComponent | string;
  version?: string | null;
}

export interface IdeToolchainJobResp {
  job: IdeInstallJob;
}

export interface IdeToolchainLocalReq {
  target: IdeTargetSpec;
  ecosystem: IdeEcosystem | string;
  path: string;
  version?: string | null;
}

export interface IdeToolchainPythonVenvReq {
  target?: IdeTargetSpec;
  root?: string | null;
  path?: string | null;
  base_python?: string | null;
}

export interface IdeToolchainPythonVenvResp {
  ok: boolean;
  venv: IdePythonVenv;
  interpreter_path: string;
}

export interface IdeShellEnvResp {
  status?: string;
  shell: string;
  vars: Record<string, string>;
  env?: Record<string, string>;
  var_count?: number;
  loaded_at?: string;
  duration_ms?: number;
  error?: string | null;
}

// ── Environments, Run Configurations & Test Runner ───────────────────────────

export interface IdeEnvVar {
  key: string;
  value?: string | null;
  secret: boolean;
  has_secret?: boolean;
}

export interface IdeHostMapping {
  from_host: string;
  from_port?: number | null;
  to_host: string;
  to_port?: number | null;
}

export type IdeNetworkBridgeHostMapping = IdeHostMapping;

export interface IdeNetworkBridgeConfig {
  enabled: boolean;
  k8s_cluster_id?: string | null;
  k8s_namespace?: string | null;
  ssh_tunnel_connection_id?: string | null;
  inject_k8s_service_env: boolean;
  containerized: boolean;
  host_mappings?: IdeHostMapping[];
}

export interface IdeBridgedServiceSummary {
  name: string;
  namespace: string;
  cluster_ip?: string | null;
  ports: number[];
  hosts?: string[];
}

export interface IdeNetBridgeTestReq {
  target: IdeTargetSpec;
  bridge: IdeNetworkBridgeConfig;
}

export interface IdeNetBridgeStatusResp {
  ok: boolean;
  cluster_name?: string | null;
  namespace?: string | null;
  ssh_tunnel_ready: boolean;
  interposer_ready: boolean;
  services: IdeBridgedServiceSummary[];
  ingress_hosts: string[];
  latency_ms: number;
  message: string;
}

export interface IdeProjectEnvironment {
  java_home?: string | null;
  kotlin_home?: string | null;
  go_root?: string | null;
  rust_toolchain?: string | null;
  zig_home?: string | null;
  cpp_toolchain?: string | null;
  dotnet_root?: string | null;
  node_home?: string | null;
  python_interpreter?: string | null;
  android_home?: string | null;
  flutter_root?: string | null;
  xcode_developer_dir?: string | null;
  dotenv_path?: string | null;
  extra_path?: string | null;
  inherit_shell_env?: boolean;
  additional_roots?: string[];
  module_sdks?: Record<string, string>;
  go_build_tags?: string[];
  module_go_build_tags?: Record<string, string[]>;
  network_bridge?: IdeNetworkBridgeConfig | null;
  env_vars: IdeEnvVar[];
}

export interface IdePythonVenv {
  path: string;
  version: string;
  kind: 'venv' | 'conda' | 'poetry' | 'uv' | string;
}

export interface IdeCreatePythonVenvReq {
  target?: IdeTargetSpec;
  root?: string | null;
  venv_dir?: string | null;
  python_version?: string | null;
}

export interface IdeCreatePythonVenvResp {
  path: string;
  interpreter_path: string;
  version: string;
}
export type IdePythonVenvResp = IdeCreatePythonVenvResp;

export interface IdeRunConfig {
  id: string;
  name: string;
  runner: IdeRunnerKind | string;
  command?: string | null;
  args: string[];
  build_flags?: string[];
  cwd?: string | null;
  env_overrides: Record<string, string>;
  env_file?: string | null;
  inherit_shell_env?: boolean;
  sdk_path?: string | null;
  toolchain_id?: string | null;
  compound_configs?: string[];
  auto_detected?: boolean;
  before_launch?: string | null;
  target_path?: string | null;
  test_filter?: string | null;
  /** Kotest: the names from the spec (`test_filter`) down to the container or test; gutter runs only. */
  test_path?: string[];
  maven_profiles?: string[];
  spring_profiles?: string[];
  skip_tests?: boolean;
  offline?: boolean;
  coverage?: boolean;
}

export interface IdeMlAcceleratorInfo {
  kind: 'mps' | 'cuda' | 'rocm' | string;
  name: string;
  memory_mb?: number | null;
  available: boolean;
}

export interface IdeEnvironmentsResp {
  env: IdeProjectEnvironment;
  python_venvs: IdePythonVenv[];
  dotenv_files: string[];
  configs: IdeRunConfig[];
  detected_configs?: IdeRunConfig[];
  effective_env?: Record<string, string>;
  accelerators?: IdeMlAcceleratorInfo[];
}

export interface IdeUpdateEnvironmentReq extends IdeProjectEnvironment {
  target: IdeTargetSpec;
  confirm_prod_targets?: boolean;
}

export interface IdeEnvironmentResp {
  env: IdeProjectEnvironment;
}

export interface IdeUpsertRunConfigReq extends IdeRunConfig {
  target: IdeTargetSpec;
}

export interface IdeRunConfigResp {
  config: IdeRunConfig;
}

export interface IdeRunConfigsResp {
  configs: IdeRunConfig[];
  detected_configs?: IdeRunConfig[];
}

export type IdeTestStatus = 'passed' | 'failed' | 'skipped' | 'running';

export interface IdeTestResult {
  name: string;
  suite?: string | null;
  status: IdeTestStatus;
  duration_ms?: number | null;
  file?: string | null;
  line?: number | null;
  message?: string | null;
}

export type IdeRunStatus = 'running' | 'passed' | 'failed' | 'stopped';

export interface IdeRunState {
  id: string;
  title: string;
  runner: string;
  status: IdeRunStatus;
  exit_code?: number | null;
  started_at?: string | number;
  duration_ms?: number | null;
  output_seq?: number;
  /** `GET /ide/runs/{id}/events?deltas=true` frames after the first: `output` holds only the lines
   *  from `output_from_seq` on (`output_delta`), `tests` only new results (`tests_delta`) or
   *  nothing because they are unchanged (`tests_omitted`). */
  output_from_seq?: number;
  output_delta?: boolean;
  output: string[];
  tests_seq?: number;
  tests_delta?: boolean;
  tests_omitted?: boolean;
  tests: IdeTestResult[];
  coverage_pct?: number | null;
  coverage_summary?: string | null;
  /** The percentage comes from a report `GET /ide/runs/{id}/coverage` serves (else from the console). */
  coverage_report?: boolean;
  /** The id of the configuration it ran: saved, `auto:` detected (sent as `adhoc`), or an ad-hoc run's own id. */
  config_id?: string | null;
  /** Stop sent SIGTERM and the program has not exited yet: a second Stop kills it. */
  stopping?: boolean;
}

/** `GET /ide/runs` / each `GET /ide/runs/events` frame: the caller's runs of the project, newest first,
 *  without output or tests (the Services list). */
export interface IdeRunsResp {
  runs: IdeRunState[];
}

export interface IdeStartRunReq {
  target: IdeTargetSpec;
  config_id?: string | null;
  adhoc?: IdeRunConfig | null;
  project_folders?: string[];
  maven_profiles?: string[];
  spring_profiles?: string[];
  skip_tests?: boolean;
  offline?: boolean;
  coverage?: boolean;
  confirm_prod_targets?: boolean;
  device_id?: string | null;
  device_platform?: 'ios' | 'android' | null;
  /** Rerun only the tests this earlier run failed (Go, Cargo, pytest, Vitest, Jest, Maven). */
  rerun_failed_of?: string | null;
}

export interface IdeRunResp {
  run: IdeRunState;
}

/** `GET /ide/runs/{id}/coverage`: a "Run with Coverage" run's merged report. */
export interface IdeCoverageFile {
  /** Relative to the target root; absolute when outside it. */
  path: string;
  covered: number[];
  partial: number[];
  missed: number[];
}

export interface IdeCoverageReport {
  pct: number;
  covered_lines: number;
  total_lines: number;
  files: IdeCoverageFile[];
}

export interface IdeCoverageResp {
  run_id: string;
  report: IdeCoverageReport;
}

/** `GET /ide/runs/{id}/history`: the last 10 test sessions of the run's configuration. */
export interface IdeTestSession {
  run_id: string;
  title: string;
  runner: string;
  status: IdeRunStatus;
  started_at: string;
  duration_ms?: number | null;
  tests: IdeTestResult[];
  total_tests?: number;
  passed_count?: number;
  failed_count?: number;
  skipped_count?: number;
  /** A summary row: `tests` is empty, `GET /ide/runs/{id}/history/{session}` returns them. */
  details_omitted?: boolean;
}

export interface IdeTestHistoryResp {
  sessions: IdeTestSession[];
}

// ── DAP Debugger Engine ──────────────────────────────────────────────────────

export type IdeDebugLanguage = 'go' | 'java' | 'kotlin' | 'rust' | 'zig' | 'cpp' | 'c' | 'csharp' | 'fsharp' | 'javascript' | 'typescript' | 'python' | 'shell' | string;

export interface IdeBreakpoint {
  path: string;
  line: number;
  enabled: boolean;
  condition?: string | null;
  hit_condition?: string | null;
  log_message?: string | null;
  verified?: boolean;
  message?: string | null;
}

export interface IdeStartDebugReq {
  target: IdeTargetSpec;
  language: string;
  config_id?: string | null;
  launch: IdeDebugLaunch;
  breakpoints?: IdeBreakpoint[];
  project_folders?: string[];
  maven_profiles?: string[];
  spring_profiles?: string[];
  skip_tests?: boolean;
  offline?: boolean;
  break_on_exceptions?: boolean;
  confirm_prod_targets?: boolean;
}

export interface IdeSetBreakpointsReq {
  breakpoints: IdeBreakpoint[];
  break_on_exceptions?: boolean;
}

export type IdeDebugState = 'starting' | 'running' | 'paused' | 'terminated' | 'error';
export type IdeDebugStoppedReason = 'breakpoint' | 'step' | 'exception' | 'pause' | string;

export interface IdeDebugThread {
  id: number;
  name: string;
}

export interface IdeStackFrame {
  id: number;
  name: string;
  path?: string | null;
  line: number;
  column?: number;
  /** DAP `instructionPointerReference`: where the Disassembly view starts. */
  instruction_pointer_reference?: string | null;
}

export interface IdeVariable {
  name: string;
  value: string;
  var_type?: string | null;
  variables_reference: number;
  indexed_variables?: number | null;
  /** DAP `memoryReference`: the variable's address (the Memory view). */
  memory_reference?: string | null;
}

export interface IdeScope {
  name: string;
  variables_reference: number;
  expensive?: boolean | null;
  variables: IdeVariable[];
}

export interface IdeInlineValue {
  line: number;
  name: string;
  value: string;
}

export type { IdeDebugLaunch, IdeDebugLaunchSpec, IdeDebugOutput, IdeDebugTarget } from './ide-debug';
import type { IdeDebugLaunch, IdeDebugOutput, IdeDebugTarget } from './ide-debug';

export interface IdeDebugSessionSnapshot {
  id: string;
  revision?: number;
  title: string;
  language: string;
  adapter: string;
  config_id?: string | null;
  launch?: IdeDebugLaunch | null;
  state: IdeDebugState;
  /** Bumped on every stop: two stops on the same line differ (DAP variable refs live one stop). */
  stop_seq?: number;
  stopped_reason?: IdeDebugStoppedReason | null;
  active_thread_id?: number | null;
  active_frame_id?: number | null;
  /** Where execution is stopped (the active thread's top frame with source). */
  paused_file?: string | null;
  paused_line?: number | null;
  /** The frame the person selected; equals the paused location right after a stop. */
  selected_frame_file?: string | null;
  selected_frame_line?: number | null;
  threads: IdeDebugThread[];
  stack_frames: IdeStackFrame[];
  scopes: IdeScope[];
  inline_values: IdeInlineValue[];
  breakpoints: IdeBreakpoint[];
  output: IdeDebugOutput[];
  /** Highest output `seq` written. `events?deltas=true` frames after the first carry only new
   *  entries (`output_delta`) or none because output is unchanged (`output_omitted`). */
  output_seq?: number;
  output_delta?: boolean;
  output_omitted?: boolean;
  error?: string | null;
  /** Next-step class of a start failure next to `error`. */
  error_kind?: 'adapter_missing' | 'toolchain_missing' | 'build_failed' | null;
  supports_set_variable?: boolean;
  /** The adapter can apply code changes to the running program (`hot_swap`, Java). */
  supports_hot_swap?: boolean;
  /** The adapter answers DAP `readMemory` / `disassemble` (lldb-dap, CodeLLDB). */
  supports_read_memory?: boolean;
  supports_disassemble?: boolean;
  /** Toolchain ecosystem of that failure (`go`, `python`, `rust`, `java`, `node`, `shell`). */
  error_ecosystem?: string | null;
  /** Root of the IDE target the session was launched from. */
  target_root?: string | null;
  /** Debug All runs: one step per test project / framework or test suite, in run order. */
  steps?: IdeDebugStep[];
  /** Index into `steps` of the step that runs now. */
  current_step?: number | null;
  /** js-debug sessions (Playwright, Karma): one entry per debugged process. */
  targets?: IdeDebugTarget[];
}


export type { IdeDebugAction, IdeDebugCommandReq, IdeDebugEvaluateReq, IdeDebugSetVariableReq, IdeDebugStep, IdeDebugStepState, IdeDebugVariablesReq } from './ide-debug-steps';
import type { IdeDebugStep } from './ide-debug-steps';

export interface IdeDebugSessionResp { session: IdeDebugSessionSnapshot; }
/** `POST /ide/debug/sessions/{id}/command`: `notice` says what `hot_swap` reloaded. */
export interface IdeDebugCommandResp { session: IdeDebugSessionSnapshot; notice?: string | null; }
export interface IdeDebugSessionsResp { sessions: IdeDebugSessionSnapshot[]; }
export interface IdeDebugVariablesResp { variables: IdeVariable[]; }
export interface IdeDebugEvaluateResp { result: string; var_type?: string | null; variables_reference: number; memory_reference?: string | null; }
export type { IdeDebugDisassembleResp, IdeDebugReadMemoryResp, IdeDisassembledInstruction, IdeProcessInfo, IdeProcessListResp } from './ide-debug';
export interface IdeDebugSetVariableResp { value: string; var_type?: string | null; variables_reference: number; }
/** GET /ide/debug/sessions/{id}/port?port= — the debuggee listens there (an agent start's `ready_port`). */
export interface IdeDebugPortResp { open: boolean; }
