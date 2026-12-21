// Wire types for docs/contracts/device-actions.md.
import type { IdeEcosystem, IdeRunConfig, IdeRunState, IdeTargetSpec } from './ide';
import type {
  PhoneHandoffBinding, PhoneHandoffSnapshot, PhoneNotificationPolicyResp, PhoneTriageEvidence,
} from './phone-operations';

export type PhoneResolveHandoffReq = PhoneHandoffBinding;
export interface PhoneResolveHandoffResp extends PhoneHandoffSnapshot {
  evidence?: PhoneTriageEvidence[];
}

export interface PhoneNotificationPreviewReq {
  action_title: string;
  prompt_text: string;
  machine_name?: string | null;
}

export interface PhoneNotificationPreviewResp {
  policy: PhoneNotificationPolicyResp['policy'];
  preview: PhoneNotificationPolicyResp['sample_preview'];
}

/** Binary HTTP body, possibly a partial upload. Read via Response.arrayBuffer(). */
export type PhoneUploadContent = ArrayBuffer;
export interface PhoneUploadContentHeaders {
  'content-type': 'application/octet-stream';
  'x-otto-upload-sha256'?: string;
}

export type IdeSourceBindingStatus = 'verified' | 'stale' | 'unverifiable';
export type IdeSourceMismatchReason =
  | { kind: 'modified_after_build'; source_mtime_ms: number; artifact_mtime_ms: number; delta_ms: number }
  | { kind: 'digest_mismatch'; expected_sha256: string; actual_sha256: string }
  | { kind: 'revision_mismatch'; running_revision: string; workspace_revision: string }
  | { kind: 'source_file_missing' };
export type IdeSourceBindingAction =
  | { action: 'rebuild_and_restart'; reason: string }
  | { action: 'inspect_matching_revision'; revision: string; file_path: string; git_show_spec: string }
  | { action: 'proceed_anyway'; warning: string };

export interface IdeSourceBindingReport {
  session_id: string;
  fingerprint: {
    artifact_path?: string;
    artifact_mtime_ms?: number;
    artifact_sha256?: string;
    built_revision?: string;
    source_digests?: Record<string, string>;
    recorded_at_ms: number;
    is_attach: boolean;
  };
  overall_status: IdeSourceBindingStatus;
  files: {
    path: string;
    status: IdeSourceBindingStatus;
    reasons?: IdeSourceMismatchReason[];
    matching_revision?: string;
    affected_breakpoint_lines?: number[];
    affected_frame_lines?: number[];
    recommended_actions?: IdeSourceBindingAction[];
  }[];
  stale_files: string[];
  rebuild_prompt?: {
    title: string;
    message: string;
    stale_files: string[];
    matching_revision?: string;
    can_step_safely: boolean;
    suggested_actions: IdeSourceBindingAction[];
  };
  checked_at_ms: number;
}

export interface IdeSourceBindingAckResp { ok: true }
export interface IdeSourceRevisionQuery { path: string; revision: string }
export interface IdeSourceRevisionResp extends IdeSourceRevisionQuery { content: string }

export type IdeCiProvider = 'git_hub_actions' | 'jenkins' | 'git_lab' | 'generic';
export interface IdeCiReproPlanReq {
  target: IdeTargetSpec;
  fixture: {
    provider?: IdeCiProvider;
    job_name: string;
    run_id?: string | null;
    url?: string | null;
    command: string;
    args?: string[];
    working_dir?: string | null;
    revision?: string | null;
    branch?: string | null;
    toolchains?: { ecosystem: IdeEcosystem; version: string; raw_hint?: string | null }[];
    env_vars?: { key: string; value?: string | null; redacted?: boolean; secret?: boolean; source_hint?: string | null }[];
    services?: { name: string; image?: string | null; host?: string | null; port?: number | null; env_key?: string | null }[];
  };
  available_services?: { name: string; host: string; port?: number | null; reachable: boolean }[];
}

export type IdeCiBlockerKind =
  | 'secret_binding_pending' | 'missing_env_value' | 'unavailable_service'
  | 'missing_toolchain' | 'toolchain_mismatch' | 'revision_mismatch' | 'unsafe_working_dir';

export interface IdeCiReproPlan {
  provider: IdeCiProvider;
  job_name: string;
  run_id?: string;
  url?: string;
  run_config: IdeRunConfig;
  revision_status:
    | { status: 'matched' | 'dirty_worktree'; revision: string }
    | { status: 'mismatch'; expected: string; actual: string; dirty_worktree: boolean; checkout_command: string }
    | { status: 'unknown'; expected?: string; actual?: string };
  toolchain_matches: {
    ecosystem: IdeEcosystem;
    requested_version: string;
    status: 'exact' | 'compatible_minor' | 'version_mismatch' | 'missing';
    matched_version?: string;
    matched_path?: string;
    message: string;
  }[];
  service_checks: {
    name: string;
    expected_host?: string;
    expected_port?: number;
    local_host?: string;
    local_port?: number;
    status: 'available' | 'unavailable' | 'port_mismatch';
    message: string;
  }[];
  env_mappings: {
    key: string;
    disposition: 'mapped' | 'secret_binding_required' | 'missing_value' | 'skipped_ci_internal' | 'blocked_dangerous';
    mapped_value?: string;
    reason: string;
  }[];
  secret_bindings: {
    key: string;
    already_in_keychain: boolean;
    mode: 'confirm_existing_keychain' | 'request_new_binding';
    source_hint?: string;
    reason: string;
  }[];
  blocking_issues: { kind: IdeCiBlockerKind; subject: string; message: string }[];
  warnings: string[];
  ready_to_run: boolean;
}

export type IdeCiSecretResolution =
  | { action: 'bind_keychain'; keychain_key?: string | null }
  | { action: 'provide_runtime_only'; value: string }
  | { action: 'omit'; reason: string };

export interface IdeCiReproSaveReq {
  target: IdeTargetSpec;
  plan: IdeCiReproPlan;
  review: {
    secret_resolutions?: Record<string, IdeCiSecretResolution>;
    supplied_env_values?: Record<string, string>;
    omitted_env_keys?: string[];
    acknowledged_blockers?: IdeCiBlockerKind[];
    override_sdk_path?: string | null;
  };
  launch?: boolean;
  confirm_prod_targets?: boolean;
}

export interface IdeCiReproSaveResp {
  run_config: IdeRunConfig;
  keychain_secret_bindings: string[];
  runtime_only_secret_keys: string[];
  run?: IdeRunState;
}

export interface IdeHistoryRecoverFolderReq {
  root?: string;
  target?: IdeTargetSpec | null;
  folder_rel_prefix: string;
  selected_rel_paths?: string[] | null;
  force_overwrite_rel_paths?: string[];
  /** Defaults to false. Set explicitly to true for a preview. */
  dry_run?: boolean;
}

export interface IdeHistoryRecoverFolderResp {
  folder_prefix: string;
  dry_run: boolean;
  items: {
    entry_id: string;
    path: string;
    rel_path: string;
    timestamp_ms: number;
    size_bytes: number;
    status: 'clean_restore' | 'collision_exists' | 'missing_blob';
    restored: boolean;
  }[];
  restored_count: number;
  skipped_collision_count: number;
  missing_blob_count: number;
}

export interface IdeLspCheckRootReq {
  target: IdeTargetSpec;
  lang: string;
  file_path: string;
  active_lsp_root?: string | null;
}

export interface IdeLspCheckRootResp {
  file_path: string;
  active_lsp_root: string;
  expected_project_root: string;
  mismatch_kind: 'matches' | 'nested_subproject' | 'outside_workspace' | 'sibling_project';
  is_mismatched: boolean;
  reason: string;
}

export interface IdeFormatConfigReq {
  target: IdeTargetSpec;
  path: string;
  user_tab_size?: number | null;
  user_indent_style?: string | null;
  user_eol?: string | null;
}

export interface IdeFormatConfigResp {
  layers: { scope: string; source_label: string; settings: Record<string, string> }[];
  conflicts: {
    key: string;
    effective_value: string;
    winning_scope: string;
    overridden_values: [string, string][];
  }[];
}

export interface IdeNotebookActiveKernelsReq {
  target: IdeTargetSpec;
  memory_budget_bytes?: number | null;
}

export interface IdeNotebookActiveKernelsResp {
  total_kernels: number;
  max_kernels: number;
  total_rss_bytes: number;
  memory_budget_bytes: number;
  utilization_pct: number;
  pressure_level: 'normal' | 'elevated' | 'high' | 'critical';
  kernels: {
    kernel_id: string;
    owner: string;
    project_key: string;
    notebook_path: string;
    config_id: string;
    config_name: string;
    language: string;
    interpreter: string;
    state: string;
    pid?: number;
    rss_bytes: number;
    share_of_budget_pct: number;
    idle_secs: number;
    eviction_candidate: boolean;
  }[];
  recommended_action?: string;
}

export interface IdeNotebookVerifyReproReq {
  target: IdeTargetSpec;
  notebook_path: string;
  raw_ipynb: string;
  kernel_id?: string | null;
  interpreter?: string | null;
  trust_kernel?: boolean;
  cell_timeout_secs?: number | null;
  strict_output_match?: boolean;
}

export type IdeNotebookOrderIssue = { cell_index: number } & (
  | { kind: 'out_of_order'; execution_count: number; previous_cell_index: number; previous_execution_count: number }
  | { kind: 'execution_gap'; execution_count: number; expected_next: number }
  | { kind: 'duplicate_execution_count'; execution_count: number }
  | { kind: 'unexecuted_cell_with_outputs' }
  | { kind: 'unexecuted_cell_before_executed'; later_executed_cell_index: number }
);

export interface IdeNotebookVerifyReproResp {
  verdict: 'reproducible' | 'reproducible_with_warnings' | 'non_deterministic' | 'failed_hidden_state' | 'failed_execution';
  safe_to_share: boolean;
  summary: string;
  total_code_cells: number;
  executed_code_cells: number;
  first_failing_cell_index?: number;
  first_failing_cell_error?: string;
  out_of_order_issues: IdeNotebookOrderIssue[];
  hidden_state_cells: number[];
  non_deterministic_cells: number[];
  cells: {
    cell_index: number;
    code_cell_ordinal: number;
    cell_id?: string;
    original_execution_count?: number;
    replay_execution_count?: number;
    status: 'matched' | 'output_drifted' | 'failed' | 'skipped_after_failure';
    elapsed_ms: number;
    original_outputs: unknown[];
    replayed_outputs: unknown[];
    error_name?: string;
    error_value?: string;
    likely_hidden_state: boolean;
    hidden_state_reason?: string;
    output_diff_summary?: string;
  }[];
  original_outputs_preserved: boolean;
  original_notebook_sha256: string;
  elapsed_ms: number;
}
