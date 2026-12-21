import type { Id } from './core';
import type { BrowserViewport, BrowserLiveSession } from './browser';

// Reader evidence, diagnostics and live recovery. See docs/contracts/context-operations.md.

export interface BrowserPageQuery {
  url: string;
  include_html?: string | null;
  fresh?: string | null;
  preserve_cache?: string | null;
}

export interface QuoteAnchor {
  exact: string;
  prefix?: string;
  suffix?: string;
}

export interface SourceProvenance {
  url: string;
  title: string;
  fetched_at: string;
  content_sha256: string;
  selector?: string;
  quote_anchor?: QuoteAnchor;
  excerpt_sha256?: string;
}

export interface BrowserCreateAnnotationReq {
  url: string;
  selector: string;
  excerpt?: string;
  text?: string;
  comment?: string;
  color?: string | null;
  tab_id?: Id | null;
  title?: string | null;
  fetched_at?: string | null;
  content_sha256?: string | null;
  quote_anchor?: QuoteAnchor | null;
}

export interface BrowserVerifyAnnotationReq {
  /** Supplying text bypasses the browser fetch. */
  current_text?: string | null;
  current_selector_text?: string | null;
  current_fetched_at?: string | null;
  /** Defaults to true for a browser fetch. */
  fresh?: boolean | null;
}

export interface ProvenanceComparison {
  status: DriftStatus;
  url: string;
  title: string;
  selector: string | null;
  saved_fetched_at: string;
  current_fetched_at: string;
  saved_content_sha256: string;
  current_content_sha256: string;
  saved_excerpt: string;
  current_excerpt: string | null;
  diff_lines: string[];
}

export type DriftStatus = 'verified' | 'page_changed_quote_intact' | 'excerpt_changed';

export interface BrowserPageDiagnostics {
  source_url: string;
  omitted_sections: BrowserOmittedSection[];
  js_render_diff: BrowserJsRenderDiff;
  embedded_documents: BrowserEmbeddedDocumentInfo[];
  partial_load: BrowserPartialLoadReport;
  redirect: BrowserRedirectSummary;
  canonical_url: string;
}

export interface BrowserOmittedSection {
  source_url: string;
  tag: string;
  label: string;
  count: number;
  char_count: number;
  reason: string;
  sample_headings: string[];
}

export interface BrowserJsRenderDiff {
  source_url: string;
  js_executed: boolean;
  changed: boolean;
  added_lines: number;
  removed_lines: number;
  added_chars: number;
  removed_chars: number;
  summary: string;
  sample_additions: string[];
  sample_removals: string[];
  dynamic_signals: string[];
}

export interface BrowserEmbeddedDocumentInfo {
  source_url: string;
  tag: string;
  src: string | null;
  title: string;
  media_type: string | null;
  accessible: boolean;
  fallback_text: string;
  reason: string;
}

export interface BrowserFailedResource {
  source_url: string;
  url: string;
  resource_type: string;
  status: number | null;
  reason: string;
}

export interface BrowserPartialLoadReport {
  source_url: string;
  partial: boolean;
  failed_count: number;
  resources: BrowserFailedResource[];
}

export interface BrowserRedirectSummary {
  requested_url: string;
  final_url: string;
  requested_host: string;
  final_host: string;
  redirected: boolean;
  cross_domain: boolean;
  hops: string[];
}

export interface BrowserAuthExpiryStatus {
  source_url: string;
  domain: string;
  expired: boolean;
  severity: string;
  redirected_to_login: boolean;
  reason: string;
  action_hint: string;
}

export interface ScrollPosition {
  x: number;
  y: number;
}

export type NavigationSafety = 'safe_read_only' | 'pending_form_submission';

export interface PendingFormState {
  form_page_url: string;
  action_target: string;
  method: string;
  dirty_field_count: number;
  recorded_at: string;
}

export interface TabRecoverySnapshot {
  tab_id: string;
  workspace_id: string;
  owner_id: string;
  safe_url: string;
  title: string;
  method: 'GET';
  scroll: ScrollPosition;
  annotation_ids: string[];
  safety: NavigationSafety;
  pending_form?: PendingFormState;
  crashed: boolean;
  updated_at: string;
}

export type TabRestoreAction = 'restore_safe_get' | 'restore_safe_hold_form' | 'skip_unsafe_url';

export interface TabRecoveryDecision {
  tab_id: string;
  action: TabRestoreAction;
  restore_url: string | null;
  title: string;
  scroll: ScrollPosition;
  annotation_ids: string[];
  resubmit_blocked: boolean;
  pending_form?: PendingFormState;
  reason: string;
}

export interface SessionRecoveryPlan {
  workspace_id: string;
  owner_id: string;
  tabs: TabRecoveryDecision[];
  safe_restorable_count: number;
  blocked_form_count: number;
  preserved_annotation_count: number;
}

export interface BrowserLiveRecoverReq {
  viewport?: BrowserViewport | null;
  profile?: string | null;
}

export interface BrowserLiveRecoverResp {
  session: BrowserLiveSession;
  recovery: TabRecoveryDecision;
}

export interface BrowserLiveContainResp {
  closed_sessions: number;
}
