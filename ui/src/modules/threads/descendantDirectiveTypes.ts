// Types, prompt formatting, and safe JSON ledger persistence for Threads
// descendant directives (OT-03.02).

import { safeJsonParseObject } from '../../lib/safeJson.ts';
import { lsGet, lsSet } from '../../lib/storage.ts';
import type { BadgeTone } from '../../lib/status.ts';

export const DIRECTIVE_LEDGER_STORAGE_KEY = 'otto.threads.descendantDirectives.v1';
export const MAX_REVISIONS_PER_PARENT = 25;

export type DescendantAdoptionState =
  | 'pending'
  | 'acknowledged'
  | 'diverged'
  | 'incompatible'
  | 'skipped';

export type DirectiveDeliveryStatus = 'queued' | 'delivered' | 'failed' | 'not_sent';

export type ReviewHoldResolution = 'approved' | 'rerun_requested' | 'discarded';

export interface DescendantDirectiveEntry {
  descendantId: string;
  title: string;
  provider: string | null;
  selected: boolean;
  state: DescendantAdoptionState;
  /** Highest directive revision adopted by this descendant (null if none yet). */
  adoptedRevision: number | null;
  /** Revision active when this descendant produced its latest observed result. */
  resultRevision: number | null;
  /** Latest assistant turn id observed when issuing the directive (baseline). */
  baselineTurnId: string | null;
  /** Assistant turn id observed when acknowledging or diverging. */
  observedTurnId: string | null;
  deliveryStatus: DirectiveDeliveryStatus;
  deliveryError: string | null;
  /** True while merge/accept is gated pending explicit user review. */
  heldForReview: boolean;
  holdReason: string | null;
  resolution: ReviewHoldResolution | null;
  resolvedAt: string | null;
  updatedAt: string;
  /** Compact 1-line excerpt of the descendant's latest result or acknowledgement. */
  evidencePreview: string | null;
}

export interface DescendantDirective {
  directiveId: string;
  parentThreadId: string;
  revision: number;
  instruction: string;
  issuedAt: string;
  supersedesDirectiveId: string | null;
  targetIds: string[];
  entries: Record<string, DescendantDirectiveEntry>;
}

export interface DirectiveLedger {
  version: 1;
  /** Ordered oldest -> newest revisions per parentThreadId. */
  byParent: Record<string, DescendantDirective[]>;
}

export interface DescendantTurnSample {
  turnId: string;
  role: 'user' | 'assistant';
  text: string;
  completedAt?: string | null;
}

export interface DescendantSnapshot {
  id: string;
  title: string;
  provider?: string | null;
  status: string;
  latestTurnId?: string | null;
  latestTurnAt?: string | null;
  latestOutputText?: string | null;
  /** Chronological turns observed in the descendant thread (oldest -> newest). */
  turns?: readonly DescendantTurnSample[];
}

export interface DirectiveCounts {
  targeted: number;
  adopted: number;
  pending: number;
  heldForReview: number;
  diverged: number;
  incompatible: number;
  skipped: number;
  approved: number;
  discarded: number;
  total: number;
}

export interface DescendantMergeGate {
  allowed: boolean;
  reason: string | null;
  heldIds: string[];
  pendingIds: string[];
  discardedIds: string[];
}

export interface AdoptionBadgeInfo {
  tone: BadgeTone;
  label: string;
  statusKey: string;
  hint: string;
}

export interface IssueDirectiveInput {
  parentThreadId: string;
  instruction: string;
  descendants: readonly DescendantSnapshot[];
  selectedIds: readonly string[];
  directiveId?: string;
  issuedAt?: string;
}

export interface DeliveryOutcome {
  descendantId: string;
  ok: boolean;
  error?: string | null;
}

export interface ReconcileOptions {
  nowIso?: string;
  /** Optional custom compatibility check returning an incompatibility reason if output conflicts. */
  detectConflict?: (
    directive: DescendantDirective,
    snapshot: DescendantSnapshot,
    outputText: string,
  ) => string | null;
}

export function compactPreview(raw: string | null | undefined, maxLen = 140): string | null {
  if (!raw) return null;
  const oneLine = raw.replace(/\s+/g, ' ').trim();
  if (!oneLine) return null;
  return oneLine.length > maxLen ? `${oneLine.slice(0, maxLen - 1).trimEnd()}…` : oneLine;
}

export function createEmptyLedger(): DirectiveLedger {
  return { version: 1, byParent: {} };
}

function isValidAdoptionState(v: unknown): v is DescendantAdoptionState {
  return v === 'pending' || v === 'acknowledged' || v === 'diverged' || v === 'incompatible' || v === 'skipped';
}

function isValidDeliveryStatus(v: unknown): v is DirectiveDeliveryStatus {
  return v === 'queued' || v === 'delivered' || v === 'failed' || v === 'not_sent';
}

function isValidResolution(v: unknown): v is ReviewHoldResolution {
  return v === 'approved' || v === 'rerun_requested' || v === 'discarded';
}

function sanitizeEntry(raw: unknown): DescendantDirectiveEntry | null {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null;
  const r = raw as Record<string, unknown>;
  if (typeof r.descendantId !== 'string' || !r.descendantId || typeof r.title !== 'string') return null;
  if (!isValidAdoptionState(r.state)) return null;
  return {
    descendantId: r.descendantId,
    title: r.title,
    provider: typeof r.provider === 'string' ? r.provider : null,
    selected: Boolean(r.selected),
    state: r.state,
    adoptedRevision: typeof r.adoptedRevision === 'number' && Number.isFinite(r.adoptedRevision) ? r.adoptedRevision : null,
    resultRevision: typeof r.resultRevision === 'number' && Number.isFinite(r.resultRevision) ? r.resultRevision : null,
    baselineTurnId: typeof r.baselineTurnId === 'string' ? r.baselineTurnId : null,
    observedTurnId: typeof r.observedTurnId === 'string' ? r.observedTurnId : null,
    deliveryStatus: isValidDeliveryStatus(r.deliveryStatus) ? r.deliveryStatus : 'queued',
    deliveryError: typeof r.deliveryError === 'string' ? r.deliveryError : null,
    heldForReview: Boolean(r.heldForReview),
    holdReason: typeof r.holdReason === 'string' ? r.holdReason : null,
    resolution: isValidResolution(r.resolution) ? r.resolution : null,
    resolvedAt: typeof r.resolvedAt === 'string' ? r.resolvedAt : null,
    updatedAt: typeof r.updatedAt === 'string' ? r.updatedAt : new Date(0).toISOString(),
    evidencePreview: typeof r.evidencePreview === 'string' ? r.evidencePreview : null,
  };
}

function sanitizeDirective(raw: unknown): DescendantDirective | null {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null;
  const r = raw as Record<string, unknown>;
  if (
    typeof r.directiveId !== 'string' || !r.directiveId ||
    typeof r.parentThreadId !== 'string' || !r.parentThreadId ||
    typeof r.revision !== 'number' || !Number.isInteger(r.revision) || r.revision < 1 ||
    typeof r.instruction !== 'string' || !r.instruction.trim() ||
    typeof r.issuedAt !== 'string' || !r.issuedAt
  ) {
    return null;
  }
  const rawEntries = r.entries && typeof r.entries === 'object' && !Array.isArray(r.entries)
    ? (r.entries as Record<string, unknown>)
    : {};
  const entries: Record<string, DescendantDirectiveEntry> = {};
  for (const [k, v] of Object.entries(rawEntries)) {
    const clean = sanitizeEntry(v);
    if (clean) entries[k] = clean;
  }
  const targetIds = Array.isArray(r.targetIds)
    ? r.targetIds.filter((id): id is string => typeof id === 'string' && id.length > 0)
    : Object.values(entries).filter((e) => e.selected).map((e) => e.descendantId);
  return {
    directiveId: r.directiveId,
    parentThreadId: r.parentThreadId,
    revision: r.revision,
    instruction: r.instruction,
    issuedAt: r.issuedAt,
    supersedesDirectiveId: typeof r.supersedesDirectiveId === 'string' ? r.supersedesDirectiveId : null,
    targetIds,
    entries,
  };
}

/** Parse a persisted directive ledger safely (never throws on corrupt or empty input). */
export function parseDirectiveLedger(raw: string | null | undefined): DirectiveLedger {
  const parsed = safeJsonParseObject<Record<string, unknown> | null>(raw, null);
  if (!parsed || parsed.version !== 1) return createEmptyLedger();
  const rawByParent = parsed.byParent;
  if (!rawByParent || typeof rawByParent !== 'object' || Array.isArray(rawByParent)) {
    return createEmptyLedger();
  }
  const byParent: Record<string, DescendantDirective[]> = {};
  for (const [parentId, list] of Object.entries(rawByParent as Record<string, unknown>)) {
    if (!parentId || !Array.isArray(list)) continue;
    const valid = list
      .map(sanitizeDirective)
      .filter((d): d is DescendantDirective => d !== null)
      .sort((a, b) => a.revision - b.revision)
      .slice(-MAX_REVISIONS_PER_PARENT);
    if (valid.length > 0) byParent[parentId] = valid;
  }
  return { version: 1, byParent };
}

export function serializeDirectiveLedger(ledger: DirectiveLedger): string {
  const trimmed: Record<string, DescendantDirective[]> = {};
  for (const [parentId, list] of Object.entries(ledger.byParent)) {
    if (list.length > 0) trimmed[parentId] = list.slice(-MAX_REVISIONS_PER_PARENT);
  }
  return JSON.stringify({ version: 1, byParent: trimmed });
}

export function loadDirectiveLedger(get: (key: string) => string | null = lsGet): DirectiveLedger {
  return parseDirectiveLedger(get(DIRECTIVE_LEDGER_STORAGE_KEY));
}

export function saveDirectiveLedger(
  ledger: DirectiveLedger,
  set: (key: string, value: string) => void = lsSet,
): void {
  set(DIRECTIVE_LEDGER_STORAGE_KEY, serializeDirectiveLedger(ledger));
}

export function directivesForParent(
  ledger: DirectiveLedger,
  parentThreadId: string | null | undefined,
): readonly DescendantDirective[] {
  if (!parentThreadId) return [];
  return ledger.byParent[parentThreadId] ?? [];
}

export function latestDirectiveForParent(
  ledger: DirectiveLedger,
  parentThreadId: string | null | undefined,
): DescendantDirective | null {
  const list = directivesForParent(ledger, parentThreadId);
  return list.length > 0 ? list[list.length - 1] : null;
}

/** Machine-trackable header tag embedded in prompts sent to descendant threads. */
export function directiveTag(directive: Pick<DescendantDirective, 'directiveId' | 'revision'>): string {
  return `[Directive rev ${directive.revision} · ${directive.directiveId}]`;
}

/** Format the versioned instruction payload dispatched to selected descendants. */
export function formatDirectivePrompt(
  directive: Pick<DescendantDirective, 'directiveId' | 'revision' | 'instruction' | 'supersedesDirectiveId'>,
  parentTitle?: string | null,
): string {
  const from = parentTitle?.trim() ? ` from “${parentTitle.trim()}”` : '';
  const supersedes = directive.supersedesDirectiveId
    ? ` (supersedes ${directive.supersedesDirectiveId})`
    : '';
  return [
    `${directiveTag(directive)} Updated requirement${from}${supersedes}:`,
    directive.instruction.trim(),
    '',
    `Please reply with “Adopted rev ${directive.revision}” once you apply this update, or explain why your current work conflicts with rev ${directive.revision}.`,
  ].join('\n');
}
