// Security Review targets, accounts and run config (docs/contracts/api.md
// "Security review targets"; Rust: otto-security `review`, otto-flows
// `security.rs`). Secrets are write-only: a GET never carries one.
import type { Id } from './core';

export type SecurityEnvironment = 'local' | 'staging' | 'production';
export type SecurityProfileKind = 'login' | 'static';
export type SecurityProfileRole = 'primary' | 'secondary';
export type SecurityVerdict = 'confirmed' | 'questionable' | 'dismissed';

/** Known-by-design behaviour neither the reachability check nor method tampering reports. */
export interface SecurityExpected {
  method: string;
  status: number;
  note?: string;
}

/** The person's scope confirmation; binds the addresses the host resolved to. */
export interface SecurityTargetConfirmation {
  confirmed_by: string;
  confirmed_at: string;
  addresses: string[];
  expires_at: string;
}

export interface SecurityTarget {
  id: Id;
  workspace_id: Id;
  created_by: string;
  name: string;
  /** Origin plus an optional base path; no userinfo, query or fragment. */
  base_url: string;
  repo_path: string;
  environment: SecurityEnvironment;
  allow_private: boolean;
  allowed_methods: string[];
  unsafe_methods_ok: boolean;
  path_excludes: string[];
  expected: SecurityExpected[];
  rate_rps: number;
  max_concurrency: number;
  request_budget: number;
  /** Null until confirmed; an edit of the URL, methods or private access clears it. */
  confirmation: SecurityTargetConfirmation | null;
  /** The target's accounts, masked. */
  profiles: SecurityAuthProfile[];
  created_at: string;
  updated_at: string;
}

export interface UpsertSecurityTarget {
  name: string;
  base_url: string;
  /** A folder inside any workspace the caller can open, or inside a repository registered in one. */
  repo_path: string;
  environment: SecurityEnvironment;
  unsafe_methods_ok?: boolean;
  path_excludes?: string[];
  expected?: SecurityExpected[];
  rate_rps?: number;
  request_budget?: number;
}

/** What a confirm would bind (`POST /security-targets/{id}/resolve`). */
export interface SecurityResolveResult {
  addresses: string[];
  private: boolean;
  refusal?: string | null;
}

export interface ConfirmSecurityTarget {
  addresses: string[];
  allow_private: boolean;
  acknowledged: true;
  /** A production target is confirmed by typing its host name. */
  typed_host?: string | null;
}

export interface SecurityLoginSpec {
  method: string;
  /** A path on the target, may use `{{var}}`. */
  path: string;
  content_type: 'application/json' | 'application/x-www-form-urlencoded';
  /** Uses `{{username}}` / `{{password}}`; the daemon substitutes them. */
  body_template: string;
  /** Non-secret template values (e.g. `brand_id`). */
  vars: Record<string, string>;
  /** `name`: a JSON path (`$.data.token`), a header name or a cookie name. */
  extract: { from: 'json' | 'header' | 'cookie'; name: string };
}

export interface SecurityInject {
  as: 'bearer' | 'header' | 'cookie';
  /** Header or cookie name; empty for bearer. */
  name: string;
}

export interface SecurityLastLogin {
  at: string;
  ok: boolean;
  status: number | null;
  detail: string;
}

/** An account as GET returns it: `has_secret` and a masked hint, never the value. */
export interface SecurityAuthProfile {
  id: Id;
  target_id: Id;
  name: string;
  role: SecurityProfileRole;
  kind: SecurityProfileKind;
  login: SecurityLoginSpec | null;
  inject: SecurityInject;
  logout_paths: string[];
  has_secret: boolean;
  /** e.g. `pl…@…`; empty when there is none. */
  username_hint: string;
  last_login: SecurityLastLogin | null;
  created_at: string;
  updated_at: string;
}

/** Write-only secret: `login` → username + password, `static` → value. */
export type SecurityProfileSecret = { username: string; password: string } | { value: string };

export interface UpsertAuthProfile {
  name: string;
  role: SecurityProfileRole;
  kind: SecurityProfileKind;
  login?: SecurityLoginSpec | null;
  inject: SecurityInject;
  logout_paths?: string[];
  /** Omitted on an update = keep the stored one. */
  secret?: SecurityProfileSecret;
}

/** `POST /security-profiles/{id}/test`: what the login gave, never the token. */
export interface LoginTestResult {
  ok: boolean;
  /** What happened, in words (the failure reason when `ok` is false). */
  detail: string;
  status: number | null;
  token_found_in: string | null;
  token_kind: 'jwt' | 'opaque' | null;
  length: number;
  /** `exp` in Unix seconds. */
  jwt: { alg: string; exp: number | null; claims_keys: string[] } | null;
}

export type SecurityCheckKey = 'sast' | 'deps' | 'secrets' | 'iac' | 'dast' | 'nuclei' | 'zap';
export type SecurityLane = 'access_control' | 'auth_session' | 'injection' | 'server_side' | 'exposure' | 'business_logic';

export interface SecurityRunTarget {
  target_id: Id;
  /** Profile ids; null = unauthenticated. */
  primary: Id | null;
  secondary: Id | null;
}

/** `FlowPresetConfig.security` (rides in `config_override`): a Security Review with live targets. */
export interface SecurityRunConfig {
  checks: SecurityCheckKey[];
  lanes: SecurityLane[];
  targets: SecurityRunTarget[];
  /** Repository roots for the source checks; empty = the flow folder. */
  repos: string[];
  /** false = report only (the default). */
  fix: boolean;
  /** Written by the daemon at start from the stored confirmations; ignored on input. */
  authorization?: string;
}

/** `ThreadFlowFinding.meta` of a security finding. */
export interface SecurityFindingMeta {
  severity?: 'critical' | 'high' | 'medium' | 'low' | 'info' | null;
  cwe?: string | null;
  cve?: string | null;
  target?: string | null;
  request_ids?: string[];
  engine?: string | null;
  fingerprint?: string | null;
}

/** One redacted line of the run's request log. */
export interface SecurityRequestRecord {
  request_id: string;
  at: string;
  /** The thread that asked, or the daemon job. */
  caller: string;
  target: string;
  /** `[profile:name]` or null when sent without a credential. */
  profile: string | null;
  method: string;
  path: string;
  status: number | null;
  error: string | null;
  request_bytes: number;
  response_bytes: number;
  elapsed_ms: number;
  note: string;
  /** Redacted response excerpt, ≤ 8 KiB. */
  excerpt: string;
}

export type SecurityReportFormat = 'sarif' | 'markdown' | 'json';
