// Typed REST wrappers over the existing workspace context diagnostics,
// comparison, audit, and request-budget routes (`crates/otto-context/src/http.rs`).
import { api } from './api/client';

export interface ApiRequestBudgetReservation {
  context_window_tokens: number;
  min_user_request_tokens: number;
  response_headroom_tokens: number;
}

export interface ApiRequestBudgetResp {
  request_budget: ApiRequestBudgetReservation | null;
}

export interface ApiInstructionOrderItem {
  index: number;
  section_id: string;
  title: string;
  category: string;
  origin: string;
  scope: string;
  delivery_channel: string;
  optional: boolean;
  included: boolean;
  line_count: number;
  byte_count: number;
  estimated_tokens: number;
  stale: boolean;
  stale_reason?: string | null;
}

export interface ApiProviderInstructionOrder {
  workspace_id: string;
  cwd: string;
  provider: string;
  skipped: boolean;
  delivery_mode: string;
  instructions_file?: string | null;
  context_version: number;
  items: ApiInstructionOrderItem[];
  total_tokens: number;
  total_lines: number;
  bundle_hash: string;
}

export interface ApiOrderDifference {
  section_id: string;
  left_index?: number | null;
  right_index?: number | null;
  detail: string;
}

export interface ApiSideBySideOrderPreview {
  workspace_id: string;
  left: ApiProviderInstructionOrder;
  right: ApiProviderInstructionOrder;
  differences: ApiOrderDifference[];
}

export interface ApiSectionTokenUsage {
  section_id: string;
  label: string;
  category: string;
  bytes: number;
  lines: number;
  estimated_tokens: number;
  share_pct: number;
  optional: boolean;
  truncated: boolean;
}

export interface ApiContextTokenBreakdown {
  workspace_id: string;
  provider: string;
  total_tokens: number;
  budget_tokens: number;
  over_budget_tokens: number;
  sections: ApiSectionTokenUsage[];
}

export interface ApiReferenceContribution {
  workspace_id: string;
  reference: string;
  mode: string;
  path_only: boolean;
  inlined_bytes: number;
  reason: string;
}

export interface ApiDuplicateSkillRuleReport {
  skills_scanned: string[];
  duplicates: Array<{
    normalized_rule: string;
    display_rule: string;
    occurrences: Array<{
      skill_name: string;
      source_path: string;
      line: number;
      raw_text: string;
    }>;
    redundant_tokens: number;
  }>;
  total_redundant_tokens: number;
}

export interface ApiProviderSkipDiagnostic {
  workspace_id: string;
  provider: string;
  skipped_entirely: boolean;
  skipped_items: Array<{
    item_kind: string;
    label: string;
    reason: string;
  }>;
  delivery_mechanism: string;
  recommendation: string;
}

export interface ApiAuditContextReq {
  provider?: string;
  providers?: string[];
  cwd?: string;
  context_window_tokens?: number;
  min_user_request_tokens?: number;
  response_headroom_tokens?: number;
}

export interface ApiAuditContextResp {
  token_breakdown: ApiContextTokenBreakdown;
  reference_contributions: ApiReferenceContribution[];
  duplicate_skill_rules: ApiDuplicateSkillRuleReport;
  provider_skips: ApiProviderSkipDiagnostic[];
}

export interface ApiCompareProvidersReq {
  left_provider: string;
  right_provider: string;
  cwd?: string;
  expected_latest_version?: number;
}

const wsBase = (wsId: string) => `/workspaces/${encodeURIComponent(wsId)}/context`;

export const contextMemoryApi = {
  getRequestBudget: (wsId: string) =>
    api.get<ApiRequestBudgetResp>(`${wsBase(wsId)}/request-budget`),
  putRequestBudget: (wsId: string, request_budget: ApiRequestBudgetReservation | null) =>
    api.put<ApiRequestBudgetResp>(`${wsBase(wsId)}/request-budget`, { request_budget }),
  compareProviders: (wsId: string, req: ApiCompareProvidersReq) =>
    api.post<ApiSideBySideOrderPreview>(`${wsBase(wsId)}/compare-providers`, req),
  auditWorkspaceContext: (wsId: string, req: ApiAuditContextReq) =>
    api.post<ApiAuditContextResp>(`${wsBase(wsId)}/audit`, req),
};
