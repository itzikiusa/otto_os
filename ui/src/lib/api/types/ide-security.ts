export type SecurityCheck =
  | 'vulnerability'
  | 'secret'
  | 'misconfiguration'
  | 'license'
  | 'sast'
  | 'dast'
  | 'edge';
export type SecuritySeverity = 'critical' | 'high' | 'medium' | 'low' | 'unknown';
export type SecurityScanStatus = 'queued' | 'running' | 'completed' | 'failed' | 'cancelled';
export type SecurityFindingRelevance =
  | 'applicable'
  | 'runtime_mitigated'
  | 'low_confidence'
  | 'unreachable';
export type SecurityScanStage = 'queued' | 'waiting_idle' | 'preparing' | 'hashing' | 'scanning' | 'saving';

export interface SecuritySeverityCounts {
  critical: number;
  high: number;
  medium: number;
  low: number;
  unknown: number;
}

export interface SecurityScanProgress {
  stage: SecurityScanStage;
  message: string;
  total_steps: number;
  completed_steps: number;
  current_engine?: string | null;
  current_root?: string | null;
  roots_total: number;
  roots_completed: number;
  findings_so_far: number;
  by_severity: SecuritySeverityCounts;
  elapsed_ms: number;
}

export interface ScanSettings {
  checks: SecurityCheck[];
  excludes: string[];
  parallelism: number;
  memory_mib: number;
  timeout_secs: number;
  include_tests?: boolean;
  excluded_roots?: string[];
  root_excludes?: Record<string, string[]>;
}

export type SecurityReachState = 'called' | 'no_call_found' | 'flow_reported' | 'dependency_only';
export interface SecurityReachability {
  state: SecurityReachState;
  /** root_index selects a different repository in scan.scanned_roots. */
  steps: Array<{ root_index?: number; symbol?: string; path?: string; line?: number }>;
  truncated: boolean;
}

export interface SecurityFinding {
  reachability?: SecurityReachability | null;
  fingerprint: string;
  engine: string;
  check: SecurityCheck;
  severity: SecuritySeverity;
  root: string;
  path: string;
  line: number | null;
  end_line?: number | null;
  rule: string;
  title: string;
  description: string;
  fix: string;
  cve_ids?: string[];
  cwe_ids?: string[];
  package_name?: string | null;
  installed_version?: string | null;
  fixed_version?: string | null;
  references?: string[];
  original_severity?: SecuritySeverity | null;
  relevance?: SecurityFindingRelevance | null;
  mitigation_reason?: string | null;
}

export interface SecurityEngineVersion {
  version: string;
  updated_at: string;
  checked_at: string;
}

export interface SecurityEngineRun {
  name: string;
  version: SecurityEngineVersion;
  metrics: { wall_ms: number; peak_cpu_percent: number; peak_rss_bytes: number };
  mode: 'cached' | 'incremental' | 'full';
}

export interface SecurityScanSummary {
  id: string;
  status: SecurityScanStatus;
  created_at: string;
  started_at: string | null;
  finished_at: string | null;
  engine: SecurityEngineVersion | null;
  metrics: { wall_ms: number; peak_cpu_percent: number; peak_rss_bytes: number } | null;
  error: string | null;
  count: number;
  engines: SecurityEngineRun[];
  trigger: 'manual' | 'scheduled';
  /** Engines refused (`failed: false`) or failed without failing the scan. */
  skipped: { engine: string; reason: string; failed: boolean }[];
  scanned_roots?: string[];
  truncated?: boolean;
  progress?: SecurityScanProgress | null;
}

export interface SecurityScanDetail {
  scan: SecurityScanSummary;
  findings: SecurityFinding[];
  annotations: {
    existing: string[];
    baseline: string[];
    suppressions: Record<string, string>;
  };
  progress?: SecurityScanProgress | null;
  truncated?: boolean;
  by_severity?: SecuritySeverityCounts | null;
  finding_count?: number | null;
}

export interface ProjectScans {
  settings: ScanSettings;
  engine: SecurityEngineVersion | null;
  scans: SecurityScanSummary[];
  opengrep: SecurityEngineVersion | null;
  nuclei: SecurityEngineVersion | null;
  gosec?: SecurityEngineVersion | null;
  gitleaks?: SecurityEngineVersion | null;
  govulncheck?: SecurityEngineVersion | null;
  zap?: SecurityEngineVersion | null;
  schedule: SecuritySchedule | null;
  baseline: string | null;
  roots?: string[];
  latest_detail?: SecurityScanDetail | null;
}

export interface DiscoveredEndpoint {
  method: string;
  path: string;
  root: string;
  repo: string;
  file: string;
  line?: number | null;
  framework: string;
  auth_hint?: string | null;
}

export interface DiscoveredOpenApiFile {
  root: string;
  repo: string;
  file: string;
  title?: string | null;
  version?: string | null;
  endpoint_count: number;
}

export interface RouteDiscoveryReport {
  generated_at: string;
  roots_scanned: string[];
  files_scanned: number;
  openapi_files: DiscoveredOpenApiFile[];
  endpoints: DiscoveredEndpoint[];
  truncated: boolean;
  openapi_spec: Record<string, unknown>;
}

export type SecurityOverview = ProjectScans;

export interface StartSecurityScanRequest {
  roots?: string[];
}

export interface SecurityScheduleInput {
  cron: string;
  timezone: string;
}

export interface SecuritySchedule extends SecurityScheduleInput {
  next_runs: string[];
}

export type SecurityManageAction =
  | { action: 'preview_schedule'; schedule: SecurityScheduleInput }
  | { action: 'set_schedule'; schedule: SecurityScheduleInput | null }
  | { action: 'set_suppression'; fingerprint: string; reason: string | null }
  | { action: 'set_baseline'; scan_id: string | null }
  | { action: 'import_sarif'; sarif: unknown };

export interface PassiveAuditCandidate {
  run_config_id: string;
  run_config_name: string;
  url: string;
  public: boolean;
}

export interface PassiveAuditTarget {
  run_config_id: string;
  url: string;
  allow_public: boolean;
  scheduled: boolean;
  confirmed_at: string;
}

export interface ProjectPassiveAudit {
  confirmed: PassiveAuditTarget | null;
  candidates: PassiveAuditCandidate[];
  active_schedule: ActiveScheduleState;
}

/** The exact identity a person allows for scheduled active checks. */
export interface ActiveScheduleRequest {
  run_config_id: string;
  url: string;
  confirmed_at: string;
  addresses: string[];
  cron: string;
  timezone: string;
  armed_at: string;
  template_policy: string;
}

export interface ActiveScheduleGrant {
  granted_by: string;
  granted_at: string;
  expires_at: string;
  target_run_config_id: string;
  target_url: string;
  target_confirmed_at: string;
  addresses: string[];
  schedule_cron: string;
  schedule_timezone: string;
  schedule_armed_at: string;
  template_policy: string;
  invalidated_at: string | null;
  invalid_reason: string | null;
}

export interface ActiveScheduleState {
  grant: ActiveScheduleGrant | null;
  /** What may be allowed now; null with `blocked` naming the missing condition. */
  offer: ActiveScheduleRequest | null;
  blocked: string | null;
}

export type ConfirmPassiveAudit = Omit<PassiveAuditTarget, 'confirmed_at'>;

export type RunDastRequest =
  | {
      active: true;
      owasp_zap?: boolean;
      run_config_id: string;
      url: string;
      confirmed_at: string;
    }
  | {
      active?: false;
      owasp_zap: true;
      run_config_id: string;
      url: string;
      confirmed_at: string;
    }
  | {
      active?: false;
      owasp_zap?: false;
      run_config_id?: string;
      url?: string;
      confirmed_at?: string;
    };

export type EdgeProviderKind = 'cloudflare';

export interface EdgeProviderDescriptor {
  id: EdgeProviderKind;
  name: string;
  resource_label: string;
  resource_placeholder: string;
  account_label: string;
  token_label: string;
  token_hint: string;
  capabilities: string[];
}

export interface EdgeProviderConfig {
  provider: EdgeProviderKind;
  resource_id: string;
  label: string;
  account_id: string;
  has_token: boolean;
  updated_at: string;
}

export interface ProjectEdgeSecurity {
  providers: EdgeProviderConfig[];
  supported: EdgeProviderDescriptor[];
}

export interface UpsertEdgeProviderRequest {
  resource_id: string;
  label?: string;
  account_id?: string;
  api_token?: string;
}

export interface EdgeAuditResponse {
  provider: EdgeProviderKind;
  scan_id: string;
  findings_count: number;
  summary: SecurityScanSummary;
}
