// Shared anchored-finding model and refresh-safe snapshot persistence for
// AI code review findings (Pass 5: OT-15.04 .. OT-15.25).
// Every finding retains its reviewed revision, diff side ('old' | 'new'),
// and human decision across clustering, evidence updates, governance checks,
// analytics, and storage/refresh round-trips.

import type { Finding, FindingDetail, FindingEvent, FindingSeverity, FindingStatus } from '../../lib/api/types';
import { safeJsonParse, safeJsonParseObject } from '../../lib/safeJson.ts';

export type DiffSide = 'old' | 'new';

export type FindingDecision =
  | 'open'
  | 'accepted'
  | 'fixed'
  | 'verified'
  | 'false_positive'
  | 'waived';

export interface AnchoredFindingRecord {
  id: string;
  path: string;
  line: number;
  line_end?: number | null;
  /** Exact reviewed commit SHA / revision identifier. */
  revision: string;
  /** Diff side of the changed line: 'old' (deletion/base) or 'new' (addition/head). */
  side: DiffSide;
  /** Human triage decision retained across refresh. */
  decision: FindingDecision;
  severity: FindingSeverity;
  lens: string;
  reviewer: string;
  reported_at: string;
  report_seq?: number;
  /** True when `reported_at` came from canonical ingestion metadata (not SQLite promotion time). */
  reported_at_is_ingestion?: boolean;
  /** True when `report_seq` came from canonical event `report_order` (not fallback list index). */
  has_report_seq?: boolean;
  trigger_condition: string;
  title: string;
  body: string;
  source_claim_id?: string | null;
  recovery_reason?: string | null;
  split_from_group_id?: string | null;
  source_branch?: string | null;
  linked_test?: string | null;
  linked_commit?: string | null;
  release?: string | null;
  component?: string | null;
}

export function normalizeFindingPath(path: string | null | undefined): string {
  const trimmed = (path ?? '').trim().replaceAll('\\', '/');
  return trimmed.startsWith('./') ? trimmed.slice(2) : trimmed;
}

export function normalizeTriggerText(text: string): string {
  return text
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, ' ')
    .trim();
}

/** Deterministic FNV-1a 64-bit hex digest (pure JS, no crypto.randomUUID). */
export function stableDigestHex(input: string): string {
  let h1 = 0x811c9dc5;
  let h2 = 0x9e3779b9;
  for (let i = 0; i < input.length; i++) {
    const c = input.charCodeAt(i);
    h1 ^= c;
    h1 = Math.imul(h1, 0x01000193) >>> 0;
    h2 ^= (c + i) & 0xff;
    h2 = Math.imul(h2, 0x85ebca6b) >>> 0;
  }
  return `${h1.toString(16).padStart(8, '0')}${h2.toString(16).padStart(8, '0')}`;
}

export function isConfirmedDecision(decision: FindingDecision): boolean {
  return decision === 'accepted' || decision === 'fixed' || decision === 'verified';
}

export function isUnresolvedDecision(decision: FindingDecision): boolean {
  return decision === 'open' || decision === 'accepted' || decision === 'fixed';
}

export function normalizeSeverity(raw: string): FindingSeverity {
  const s = raw.trim().toLowerCase();
  if (s === 'critical' || s === 'blocker') return 'critical';
  if (s === 'high' || s === 'bug' || s === 'error' || s === 'major') return 'high';
  if (s === 'medium' || s === 'warn' || s === 'warning') return 'medium';
  if (s === 'low' || s === 'minor') return 'low';
  return 'info';
}

export function toFindingDecision(status: FindingStatus | string): FindingDecision {
  switch (status) {
    case 'accepted':
    case 'fixed':
    case 'verified':
    case 'false_positive':
    case 'waived':
      return status;
    case 'dismissed':
      return 'false_positive';
    case 'wont_fix':
      return 'waived';
    case 'resolved':
      return 'verified';
    default:
      return 'open';
  }
}

function eventDetailObj(ev: FindingEvent | undefined): Record<string, unknown> | null {
  if (!ev || !ev.detail || typeof ev.detail !== 'object' || Array.isArray(ev.detail)) return null;
  return ev.detail as Record<string, unknown>;
}

function createdEventDetail(detail?: FindingDetail | null): Record<string, unknown> | null {
  if (!detail?.events?.length) return null;
  const created = detail.events.find((e) => e.kind === 'created');
  return eventDetailObj(created);
}

/** Extract the real triggering condition for a finding rather than equating it
 *  blindly with the finding's title (OT-15.05). */
export function extractTriggerCondition(
  finding: Finding,
  detail?: FindingDetail | null,
): string {
  const created = createdEventDetail(detail);
  const fromEvent = typeof created?.trigger_condition === 'string' ? created.trigger_condition.trim() : '';
  if (fromEvent) return fromEvent;

  // Look for an explicit Trigger:/Condition:/Cause: line in reasoning, evidence, or body.
  const sources = [finding.agent_reasoning_summary, finding.evidence, finding.body];
  for (const src of sources) {
    if (!src) continue;
    for (const line of src.split('\n')) {
      const m = line.trim().match(/^(?:trigger(?:ing)?\s*condition|trigger|condition|root\s*cause|cause)\s*[:=-]\s*(.+)$/i);
      if (m && m[1].trim()) return m[1].trim();
    }
  }

  // Distinct titles sharing the same underlying reasoning/cause should group;
  // identical titles with distinct underlying conditions should stay separate.
  const reasoning = finding.agent_reasoning_summary?.trim();
  if (reasoning && normalizeTriggerText(reasoning) !== normalizeTriggerText(finding.title ?? '')) {
    return reasoning.split('\n')[0].trim();
  }
  const bodyFirst = finding.body?.split('\n')[0]?.trim();
  if (bodyFirst && normalizeTriggerText(bodyFirst) !== normalizeTriggerText(finding.title ?? '')) {
    return bodyFirst;
  }
  return finding.title?.trim() || bodyFirst || finding.id;
}

/** Resolve the real originating reviewer (avoiding generic `'review'` when
 *  actual reviewer provenance exists — OT-15.06 / OT-15.15). */
export function extractOriginatingReviewer(
  finding: Finding,
  detail?: FindingDetail | null,
): string {
  const created = createdEventDetail(detail);
  const fromEvent = typeof created?.produced_by_agent === 'string' ? created.produced_by_agent.trim() : '';
  if (fromEvent && fromEvent.toLowerCase() !== 'review') return fromEvent;

  const produced = finding.produced_by_agent?.trim() ?? '';
  if (produced && produced.toLowerCase() !== 'review') return produced;

  const rev = finding.reviewer?.trim() ?? '';
  if (rev && rev.toLowerCase() !== 'review') return rev;

  return produced || rev || 'reviewer';
}

function inferSideFromText(text: string): DiffSide | null {
  const lower = text.toLowerCase();
  if (
    lower.includes('[side:old]') ||
    lower.includes('side=old') ||
    lower.includes('(old side)') ||
    lower.includes('(left)')
  ) {
    return 'old';
  }
  if (
    lower.includes('[side:new]') ||
    lower.includes('side=new') ||
    lower.includes('(new side)') ||
    lower.includes('(right)')
  ) {
    return 'new';
  }
  return null;
}

export interface ApiFindingAdaptOptions {
  /** Head/reviewed revision SHA (used for `new` side additions/context). */
  revision: string;
  /** Base revision SHA (used for `old` side deletions — OT-15.24). */
  baseRevision?: string | null;
  /** Explicit per-finding side override. */
  side?: DiffSide;
  /** Explicit per-finding trigger condition override. */
  triggerCondition?: string;
  /** Explicit report sequence override (only when caller has a canonical sequence). */
  reportSeq?: number;
  /** Low-priority fallback list index used ONLY when no canonical event order or saved order exists. */
  fallbackSeq?: number;
  /** Previously persisted anchor from workbench snapshot (lower priority than canonical created event). */
  savedAnchor?: Partial<Pick<AnchoredFindingRecord, 'revision' | 'side' | 'trigger_condition' | 'source_branch' | 'release' | 'component' | 'report_seq'>> | null;
  /** Optional loaded finding detail (carries canonical `created` provenance event). */
  detail?: FindingDetail | null;
  sourceBranch?: string | null;
  release?: string | null;
  component?: string | null;
}

/** Adapt an API `Finding` row into an `AnchoredFindingRecord` with real
 *  per-finding revision (base vs head), diff side (`old` | `new`), triggering
 *  condition, originating reviewer, and ingestion report order/time.
 *  Canonical `created` event metadata ALWAYS takes precedence over cached
 *  fallback snapshots (OT-15.05/06/11/15/24/25). */
export function fromApiFinding(
  finding: Finding,
  opts: ApiFindingAdaptOptions = {
    revision: 'HEAD',
  },
): AnchoredFindingRecord {
  const created = createdEventDetail(opts.detail);
  const eventSide =
    created?.diff_side === 'old' || created?.diff_side === 'new'
      ? (created.diff_side as DiffSide)
      : null;
  const side: DiffSide =
    opts.side ??
    eventSide ??
    opts.savedAnchor?.side ??
    inferSideFromText(`${finding.body}\n${finding.evidence}\n${finding.agent_reasoning_summary}`) ??
    'new';

  const eventRev =
    typeof created?.reviewed_revision === 'string' && created.reviewed_revision.trim()
      ? created.reviewed_revision.trim()
      : null;
  const defaultRev =
    side === 'old'
      ? (opts.baseRevision?.trim() || opts.revision)
      : opts.revision;
  // Canonical event revision or event-selected side's base/head SHA ALWAYS beats a stale cached fallback.
  const revision =
    eventRev ||
    (eventSide !== null ? defaultRev : null) ||
    opts.savedAnchor?.revision?.trim() ||
    defaultRev;

  const eventLens =
    typeof created?.source_lens === 'string' && created.source_lens.trim()
      ? created.source_lens.trim()
      : null;
  const eventOrder =
    typeof created?.report_order === 'number' && Number.isFinite(created.report_order)
      ? created.report_order
      : undefined;
  const eventReportedAt =
    typeof created?.reported_at === 'string' && created.reported_at.trim()
      ? created.reported_at.trim()
      : null;
  const eventTrigger =
    typeof created?.trigger_condition === 'string' && created.trigger_condition.trim()
      ? created.trigger_condition.trim()
      : '';

  // Canonical event trigger_condition ALWAYS overrides cached fallback triggers (OT-15.05).
  const trigger =
    opts.triggerCondition?.trim() ||
    eventTrigger ||
    opts.savedAnchor?.trigger_condition?.trim() ||
    extractTriggerCondition(finding, opts.detail);

  return {
    id: finding.id,
    path: normalizeFindingPath(finding.path),
    line: finding.line ?? 0,
    line_end: finding.line_end ?? null,
    revision,
    side,
    decision: toFindingDecision(finding.status),
    severity: normalizeSeverity(finding.severity),
    lens: eventLens || finding.category?.trim() || 'general',
    reviewer: extractOriginatingReviewer(finding, opts.detail),
    reported_at: eventReportedAt ?? finding.created_at,
    report_seq: eventOrder ?? opts.reportSeq ?? opts.savedAnchor?.report_seq ?? opts.fallbackSeq ?? 0,
    reported_at_is_ingestion: eventReportedAt !== null,
    has_report_seq: eventOrder !== undefined,
    trigger_condition: trigger,
    title: finding.title?.trim() || finding.body.split('\n')[0]?.trim() || 'Finding',
    body: finding.body,
    source_branch: opts.sourceBranch ?? opts.savedAnchor?.source_branch ?? null,
    linked_test: finding.linked_test ?? null,
    linked_commit: finding.linked_commit ?? null,
    release: opts.release ?? opts.savedAnchor?.release ?? null,
    component: opts.component ?? opts.savedAnchor?.component ?? null,
  };
}

/** Partition findings that a human explicitly split (`split_from_group_id`)
 *  away from automatic duplicate clustering so split members stay independent
 *  across refresh (OT-15.22). */
export function partitionSplitFindings(findings: readonly AnchoredFindingRecord[]): {
  unsplit: AnchoredFindingRecord[];
  split: AnchoredFindingRecord[];
} {
  const unsplit: AnchoredFindingRecord[] = [];
  const split: AnchoredFindingRecord[] = [];
  for (const f of findings) {
    if (f.split_from_group_id && f.split_from_group_id.trim()) {
      split.push({ ...f });
    } else {
      unsplit.push({ ...f });
    }
  }
  return { unsplit, split };
}

export interface PersistedFindingsSnapshot<TMeta = Record<string, unknown>> {
  version: 1;
  findings: AnchoredFindingRecord[];
  meta?: TMeta;
}

/** Serialize findings + workbench metadata to JSON string for refresh persistence. */
export function serializeFindingsSnapshot<TMeta = Record<string, unknown>>(
  findings: readonly AnchoredFindingRecord[],
  meta?: TMeta,
): string {
  const payload: PersistedFindingsSnapshot<TMeta> = {
    version: 1,
    findings: findings.map((f) => ({ ...f })),
    ...(meta !== undefined ? { meta } : {}),
  };
  return JSON.stringify(payload);
}

function isDiffSide(v: unknown): v is DiffSide {
  return v === 'old' || v === 'new';
}

function sanitizeFinding(raw: unknown): AnchoredFindingRecord | null {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null;
  const r = raw as Record<string, unknown>;
  if (typeof r.id !== 'string' || !r.id.trim()) return null;
  if (typeof r.revision !== 'string' || !r.revision.trim()) return null;
  if (!isDiffSide(r.side)) return null;
  return {
    id: r.id,
    path: normalizeFindingPath(typeof r.path === 'string' ? r.path : ''),
    line: typeof r.line === 'number' && Number.isFinite(r.line) ? r.line : 0,
    line_end: typeof r.line_end === 'number' ? r.line_end : null,
    revision: r.revision,
    side: r.side,
    decision: toFindingDecision(typeof r.decision === 'string' ? r.decision : 'open'),
    severity: normalizeSeverity(typeof r.severity === 'string' ? r.severity : 'info'),
    lens: typeof r.lens === 'string' && r.lens.trim() ? r.lens : 'general',
    reviewer: typeof r.reviewer === 'string' && r.reviewer.trim() ? r.reviewer : 'reviewer',
    reported_at: typeof r.reported_at === 'string' ? r.reported_at : '',
    report_seq: typeof r.report_seq === 'number' ? r.report_seq : 0,
    trigger_condition: typeof r.trigger_condition === 'string' ? r.trigger_condition : '',
    title: typeof r.title === 'string' ? r.title : '',
    body: typeof r.body === 'string' ? r.body : '',
    source_claim_id: typeof r.source_claim_id === 'string' ? r.source_claim_id : null,
    recovery_reason: typeof r.recovery_reason === 'string' ? r.recovery_reason : null,
    split_from_group_id: typeof r.split_from_group_id === 'string' ? r.split_from_group_id : null,
    source_branch: typeof r.source_branch === 'string' ? r.source_branch : null,
    linked_test: typeof r.linked_test === 'string' ? r.linked_test : null,
    linked_commit: typeof r.linked_commit === 'string' ? r.linked_commit : null,
    release: typeof r.release === 'string' ? r.release : null,
    component: typeof r.component === 'string' ? r.component : null,
  };
}

/** Restore a persisted findings snapshot using guarded `safeJsonParse` (never raw JSON.parse). */
export function refreshFindingsSnapshot<TMeta = Record<string, unknown>>(
  raw: string | null | undefined,
): PersistedFindingsSnapshot<TMeta> {
  const parsed = safeJsonParseObject<Record<string, unknown> | null>(raw, null);
  if (!parsed || !Array.isArray(parsed.findings)) {
    return { version: 1, findings: [] };
  }
  const findings: AnchoredFindingRecord[] = [];
  for (const item of parsed.findings) {
    const clean = sanitizeFinding(item);
    if (clean) findings.push(clean);
  }
  return {
    version: 1,
    findings,
    ...(parsed.meta !== undefined ? { meta: parsed.meta as TMeta } : {}),
  };
}

/** Persist a review workbench snapshot in localStorage when available. */
export function saveWorkbenchSnapshot<TMeta>(
  storageKey: string,
  findings: readonly AnchoredFindingRecord[],
  meta?: TMeta,
): void {
  try {
    if (typeof localStorage === 'undefined') return;
    localStorage.setItem(storageKey, serializeFindingsSnapshot(findings, meta));
  } catch {
    // Storage quota / private mode is non-fatal.
  }
}

/** Load a persisted workbench snapshot via `safeJsonParse`. */
export function loadWorkbenchSnapshot<TMeta>(storageKey: string): PersistedFindingsSnapshot<TMeta> {
  try {
    if (typeof localStorage === 'undefined') return { version: 1, findings: [] };
    return refreshFindingsSnapshot<TMeta>(localStorage.getItem(storageKey));
  } catch {
    return { version: 1, findings: [] };
  }
}

/** Parse arbitrary persisted JSON safely with a typed fallback (never raw JSON.parse). */
export function parsePersistedPayload<T>(raw: string | null | undefined, fallback: T): T {
  return safeJsonParse<T>(raw, fallback);
}
