// Pass 5 Vault API client — talks directly to crates/otto-vault/src/http.rs
// without touching shared ui/src/lib/api/ files.

import { api } from '../../lib/api/client';

const enc = encodeURIComponent;
const base = (ws: string, id: number) => `/workspaces/${enc(ws)}/vault/vaults/${id}`;

export interface ApiFolderMovePreview {
  from: string;
  to: string;
  is_dir: boolean;
  moved_notes: [string, string][];
  affected_backlinks: Array<{
    source_path: string;
    source_title: string;
    raw_target: string;
    current_resolved: string | null;
    proposed_target: string;
    new_resolved: string | null;
    kind: string;
    missing_target: boolean;
    context: string;
  }>;
  internal_rewrites: Array<{
    source_path: string;
    source_title: string;
    raw_target: string;
    current_resolved: string | null;
    proposed_target: string;
    new_resolved: string | null;
    kind: string;
    missing_target: boolean;
    context: string;
  }>;
  missing_targets: string[];
}

export interface ApiAmbiguousWikilink {
  src_path: string;
  raw_target: string;
  anchor?: string;
  alias?: string;
  candidates: Array<{
    path: string;
    project: string;
    qualified_wikilink: string;
    rank_score: number;
    reason: string;
  }>;
}

export interface ApiOrphanReadership {
  path: string;
  title: string;
  total_reads: number;
  recent_reads: number;
  last_read_at?: string;
  archive_caution: boolean;
  recommendation: string;
}

export interface ApiParagraphProvenance {
  paragraph_index: number;
  heading?: string;
  start_line: number;
  end_line: number;
  excerpt: string;
  source_resource?: string;
  source_revision?: string;
  generated_by?: string;
  generated_at?: string;
  level: 'inline' | 'section' | 'document' | 'unattributed';
}

export interface ApiFrontmatterRepairPreview {
  path: string;
  needs_repair: boolean;
  changes: Array<{
    field: string;
    action: string;
    before?: string;
    after: string;
    reason: string;
  }>;
  repaired_content: string;
  body_intact: boolean;
}

export interface ApiDocumentDisagreements {
  path: string;
  title: string;
  open_count: number;
  items: Array<{
    id: string;
    path: string;
    section?: string;
    reviewers: string[];
    summary: string;
    source: string;
    resolved: boolean;
  }>;
}

export interface ApiOfflineBundle {
  title: string;
  generated_at: string;
  documents: Array<{ path: string; title: string; anchor_id: string; verification: string }>;
  missing_targets: string[];
  asset_validation: {
    export_ready: boolean;
    checked_notes: number;
    resolved_assets: Array<{ source_path: string; raw_link: string; resolved_path?: string; exists: boolean }>;
    broken_assets: Array<{ source_path: string; raw_link: string; error?: string; exists: boolean }>;
  };
  markdown: string;
  printable_html: string;
}

export interface ApiSharedExtraction {
  fingerprint: string;
  heading: string;
  suggested_shared_path: string;
  suggested_embed: string;
  occurrences: Array<{ path: string; heading: string; start_line: number; end_line: number }>;
  saved_lines: number;
  preview: string;
}

export interface ApiScanExclusion {
  path: string;
  excluded: boolean;
  metadata_only: boolean;
  rule_code: string;
  explanation: string;
  remediation: string;
}

export interface ApiKnowledgeHit {
  source: 'vault' | 'memory' | 'design';
  uri: string;
  id: string;
  vault_id?: number;
  title: string;
  snippet: string;
  status: 'current' | 'superseded';
  superseded_by?: string;
  supersedes?: string[];
  updated_at: string;
  score: number;
}

export interface ApiKnowledgeSearchResp {
  hits: ApiKnowledgeHit[];
  searched_sources: Array<'vault' | 'memory' | 'design'>;
  restricted_sources: Array<'vault' | 'memory' | 'design'>;
}

export interface ApiDocDiffReport {
  breaking_count: number;
  non_breaking_count: number;
  changes: Array<{
    scope: string;
    field: string;
    kind: 'added' | 'removed' | 'type_changed' | 'required_changed' | 'description_changed';
    breaking: boolean;
    before_type?: string;
    after_type?: string;
    before_required?: boolean;
    after_required?: boolean;
    before_description?: string;
    after_description?: string;
  }>;
}

export interface ApiTemplateUpgradeResp {
  path: string;
  upgraded_content: string;
  preserved_annotations: Array<{ id: string; section?: string; content: string; placement: string }>;
  applied: boolean;
  hash?: string;
}

export interface ApiPackageCoverageReport {
  repo_root: string;
  overall_coverage_pct: number;
  packages: Array<{
    package_name: string;
    package_path: string;
    ecosystem: string;
    total_files: number;
    documented_files: number;
    coverage_pct: number;
    linked_notes: string[];
    verified_notes: number;
    undocumented_files: string[];
  }>;
}

export interface ApiFileSymbolClassification {
  path: string;
  outcome: 'parsed_with_symbols' | 'parsed_no_symbols' | 'unsupported_parser' | 'read_failed';
  language?: string;
  symbols: string[];
  reason: string;
}

export interface ApiDisconnectedClusterReport {
  from: string;
  to: string;
  components_before: number;
  components_after: number;
  newly_disconnected_clusters: string[][];
  broken_edges: [string, string][];
}

export interface ApiRunbookStepIncident {
  incident_path: string;
  incident_id: string;
  runbook_path: string;
  step_heading: string;
  summary: string;
  step_exists: boolean;
  missing_target?: string;
}

export const p5VaultApi = {
  previewMove: (ws: string, id: number, from: string, to: string) =>
    api.post<ApiFolderMovePreview>(`${base(ws, id)}/rename/preview`, { from, to }),
  moveClusterImpact: (
    ws: string,
    id: number,
    body: {
      from: string;
      to: string;
      rewrite_links?: boolean;
      previous_snapshot?: { nodes: string[]; edges: [string, string][] };
    },
  ) => api.post<ApiDisconnectedClusterReport>(`${base(ws, id)}/graph/move-impact`, body),
  ambiguousLinks: (ws: string, id: number, path?: string) =>
    api.get<ApiAmbiguousWikilink[]>(
      `${base(ws, id)}/links/ambiguous${path ? `?path=${enc(path)}` : ''}`,
    ),
  qualifyLink: (
    ws: string,
    id: number,
    body: { path: string; raw_target: string; chosen_path: string; preserve_alias?: boolean; if_hash?: string },
  ) => api.post<{ path: string; qualified_target: string; resolved_path: string | null; missing_target: boolean; hash: string }>(`${base(ws, id)}/links/qualify`, body),
  recordRead: (ws: string, id: number, path: string) =>
    api.post<void>(`${base(ws, id)}/note/read`, { path }),
  orphansWithReadership: (ws: string, id: number, days = 30) =>
    api.get<ApiOrphanReadership[]>(`${base(ws, id)}/orphans?days=${days}`),
  noteProvenance: (ws: string, id: number, path: string) =>
    api.get<ApiParagraphProvenance[]>(`${base(ws, id)}/note/provenance?path=${enc(path)}`),
  apiDiff: (
    ws: string,
    id: number,
    body: { before_path?: string; after_path?: string; before_content?: string; after_content?: string },
  ) => api.post<ApiDocDiffReport>(`${base(ws, id)}/api-diff`, body),
  upgradeTemplate: (
    ws: string,
    id: number,
    body: { path: string; new_template: string; if_hash?: string; dry_run?: boolean },
  ) => api.post<ApiTemplateUpgradeResp>(`${base(ws, id)}/template/upgrade`, body),
  previewFrontmatterRepair: (ws: string, id: number, path: string) =>
    api.post<ApiFrontmatterRepairPreview>(`${base(ws, id)}/frontmatter/repair-preview`, { path }),
  applyFrontmatterRepair: (ws: string, id: number, path: string, if_hash?: string) =>
    api.post<unknown>(`${base(ws, id)}/frontmatter/repair-apply`, { path, if_hash }),
  disagreements: (ws: string, id: number) =>
    api.get<ApiDocumentDisagreements[]>(`${base(ws, id)}/reviews/disagreements`),
  retrySection: (
    ws: string,
    id: number,
    body: { path: string; heading: string; replacement_body: string; if_hash?: string; section_index?: number },
  ) => api.post<{ section_replaced: boolean; untouched_sections: string[] }>(`${base(ws, id)}/note/retry-section`, body),
  supersedeDecision: (
    ws: string,
    id: number,
    body: { archived_path: string; replacement_path: string; reason?: string; if_hash?: string },
  ) => api.post<{ archived_path: string; replacement_path: string }>(`${base(ws, id)}/decisions/supersede`, body),
  linkIncidentStep: (
    ws: string,
    id: number,
    body: { incident_path: string; runbook_path: string; step_heading: string; incident_id?: string; summary?: string },
  ) => api.post<ApiRunbookStepIncident>(`${base(ws, id)}/incidents/link-runbook`, body),
  listRunbookIncidents: (ws: string, id: number, path: string) =>
    api.get<ApiRunbookStepIncident[]>(`${base(ws, id)}/runbooks/incidents?path=${enc(path)}`),
  runbookDuplicates: (ws: string, id: number) =>
    api.get<ApiSharedExtraction[]>(`${base(ws, id)}/runbooks/duplicates`),
  packageCoverage: (ws: string, id: number, repo_root: string) =>
    api.post<ApiPackageCoverageReport>(`${base(ws, id)}/coverage/packages`, { repo_root }),
  classifyFiles: (ws: string, id: number, repo_root: string, paths: string[]) =>
    api.post<ApiFileSymbolClassification[]>(`${base(ws, id)}/scan/classify-files`, { repo_root, paths }),
  explainExclusion: (ws: string, id: number, path: string) =>
    api.get<ApiScanExclusion>(`${base(ws, id)}/scan/explain?path=${enc(path)}`),
  offlineBundle: (
    ws: string,
    id: number,
    body: { paths: string[]; include_linked_depth?: number; title?: string },
  ) => api.post<ApiOfflineBundle>(`${base(ws, id)}/export/offline-bundle`, body),
  knowledgeSearch: (
    ws: string,
    body: {
      query: string;
      sources?: Array<'vault' | 'memory' | 'design'>;
      vault_id?: number;
      include_superseded?: boolean;
      limit?: number;
    },
  ) => api.post<ApiKnowledgeSearchResp>(`/workspaces/${enc(ws)}/vault/knowledge/search`, body),
};
